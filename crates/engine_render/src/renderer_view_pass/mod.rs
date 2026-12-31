//! Per-view batching, sorting, GPU staging uploads, and render-pass recording.
use super::*;

mod batches;
mod passes;
mod prep;
mod shadows;
#[cfg(test)]
mod tests;

pub(super) use batches::{
    batch_cull_back, compute_batch_world_bounds, is_depth_only_shadow_batch,
    order_visible_opaque_batches_bucketed_with_scratch,
};
#[cfg(test)]
pub(super) use batches::{
    order_opaque_batches_front_to_back, order_visible_opaque_batches_front_to_back_with_scratch,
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
    pub(super) preserve_for_next_view: bool,
    pub(super) use_retained: bool,
}

impl SceneRenderer {
    pub(super) fn draw_view(
        &mut self,
        request: ViewDrawRequest<'_>,
        open_encoder: &mut Option<wgpu::CommandEncoder>,
    ) -> Result<(), RenderError> {
        // Every Result exit returns cleared, bounded storage to the renderer.
        // GPU writes copy these owned values; no borrowed scene data survives.
        let preserve_for_next_view = request.preserve_for_next_view;
        let mut buffers = ViewScratch {
            uploads: self.cpu_staging.take(),
            particles: std::mem::take(&mut self.particle_scratch),
            containers: std::mem::take(&mut self.view_containers),
        };
        let result = self.draw_view_staged(request, open_encoder, &mut buffers);
        if result.is_ok() && preserve_for_next_view && self.frame_prep.opaque_batches_final {
            let preserve_meshes = self.frame_prep.live_instance_end;
            let preserve_batches = self.frame_prep.opaque_batch_end;
            let preserve_bounds = self.frame_prep.opaque_bounds_end;
            buffers
                .containers
                .recycle_with_preserved(Some((preserve_batches, preserve_bounds)));
            self.cpu_staging
                .finish_preserving_meshes(buffers.uploads, preserve_meshes, true);
        } else {
            buffers.containers.recycle();
            self.cpu_staging.finish(buffers.uploads, result.is_ok());
        }
        self.particle_scratch = buffers.particles;
        self.view_containers = buffers.containers;
        result
    }

    fn draw_view_staged<'a>(
        &mut self,
        request: ViewDrawRequest<'a>,
        open_encoder: &mut Option<wgpu::CommandEncoder>,
        staging: &mut ViewScratch,
    ) -> Result<(), RenderError> {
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
            preserve_for_next_view,
            use_retained,
        } = request;
        let mut prior_view_in_encoder = open_encoder.is_some();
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
        let effects_key = (
            entities.as_ptr() as usize,
            entities.len(),
            exclude_view_textures,
        );
        let mut hidden_emitters: BorrowedVecLease<'_, &'static str, &'a str> =
            BorrowedVecLease::new(&mut staging.containers.hidden_emitters);
        let mut effect_surfaces: BorrowedVecLease<
            '_,
            (&'static str, &'static engine_model::SurfaceDefinition),
            (&'a str, &'a engine_model::SurfaceDefinition),
        > = BorrowedVecLease::new(&mut staging.containers.effect_surfaces);
        if has_effects {
            if self.frame_prep.effects_key == Some(effects_key) {
                hidden_emitters.extend(
                    self.frame_prep
                        .hidden_emitter_indices
                        .iter()
                        .map(|&idx| entities[idx].id.as_str()),
                );
                if presence.surface {
                    effect_surfaces.extend(self.frame_prep.effect_surface_indices.iter().map(
                        |&idx| {
                            let e = &entities[idx];
                            (e.id.as_str(), e.surface.as_deref().unwrap())
                        },
                    ));
                }
            } else if multi_view {
                self.frame_prep.hidden_emitter_indices.clear();
                self.frame_prep.effect_surface_indices.clear();
                for (idx, e) in entities.iter().enumerate() {
                    if exclude_view_textures && e.view_texture.is_some() {
                        continue;
                    }
                    if !e.active {
                        self.frame_prep.hidden_emitter_indices.push(idx);
                    }
                    if presence.surface && e.surface.is_some() {
                        self.frame_prep.effect_surface_indices.push(idx);
                    }
                }
                self.frame_prep
                    .hidden_emitter_indices
                    .sort_unstable_by_key(|&idx| entities[idx].id.as_str());
                self.frame_prep
                    .hidden_emitter_indices
                    .dedup_by_key(|idx| entities[*idx].id.as_str());
                self.frame_prep
                    .effect_surface_indices
                    .sort_unstable_by_key(|&idx| entities[idx].id.as_str());
                self.frame_prep.effects_key = Some(effects_key);
                hidden_emitters.extend(
                    self.frame_prep
                        .hidden_emitter_indices
                        .iter()
                        .map(|&idx| entities[idx].id.as_str()),
                );
                if presence.surface {
                    effect_surfaces.extend(self.frame_prep.effect_surface_indices.iter().map(
                        |&idx| {
                            let e = &entities[idx];
                            (e.id.as_str(), e.surface.as_deref().unwrap())
                        },
                    ));
                }
            } else {
                hidden_emitters.extend(
                    entities
                        .iter()
                        .filter(|e| {
                            !e.active && !(exclude_view_textures && e.view_texture.is_some())
                        })
                        .map(|e| e.id.as_str()),
                );
                hidden_emitters.sort_unstable();
                hidden_emitters.dedup();
                if presence.surface {
                    effect_surfaces.extend(
                        entities
                            .iter()
                            .filter(|e| !(exclude_view_textures && e.view_texture.is_some()))
                            .filter_map(|e| {
                                e.surface.as_deref().map(|surface| (e.id.as_str(), surface))
                            }),
                    );
                    effect_surfaces.sort_unstable_by_key(|(id, _)| *id);
                }
            }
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
        let view_projection_bits = view_projection.to_cols_array().map(f32::to_bits);
        let view_camera_bits = camera_bits(&view_camera);
        let view_aspect_bits = view_aspect.to_bits();
        let view_frustum = view_projection
            .to_cols_array()
            .iter()
            .all(|v| v.is_finite())
            .then(|| gpu_bounds::FrustumPlanes::new(view_projection));
        let sprite_batches = Arc::clone(&self.sprite_batches);
        let mut sprite_quads: BorrowedVecLease<'_, sprites::Quad<'static>, sprites::Quad<'_>> =
            BorrowedVecLease::new(&mut staging.containers.sprite_quads);
        let mut xy_draws: BorrowedVecLease<'_, trails::XyDraw<'static>, trails::XyDraw<'_>> =
            BorrowedVecLease::new(&mut staging.containers.xy_draws);
        let mut cutout_batches: BorrowedVecLease<
            '_,
            sprites::QuadBatch<'static>,
            sprites::QuadBatch<'_>,
        > = BorrowedVecLease::new(&mut staging.containers.cutout_batches);
        let sprite_materials = &mut staging.containers.sprite_materials;
        let sprite_material_used = &mut staging.containers.sprite_material_used;
        let sprite_material_cache = &mut staging.containers.sprite_material_cache;
        let mut particle_frame = staging.particles.lease();
        let trail_scratch = &mut staging.containers.trail_scratch;
        let mut trail_chunks: BorrowedVecLease<'_, trails::Chunk<'static>, trails::Chunk<'_>> =
            BorrowedVecLease::new(&mut staging.containers.trail_chunks);

        let static_sprite_batch_eligible = !presence.sprite_or_tilemap
            && !sprite_batches.batches.is_empty()
            && particle_instances.is_empty()
            && trail_strips.is_empty()
            && !presence.decal
            && !presence.pixel_sprite;
        let static_sprite_batch_hit = static_sprite_batch_eligible
            && self.static_sprite_batch_cache.valid
            && self.static_sprite_batch_cache.sprite_batches_revision
                == self.sprite_batches_revision
            && self.static_sprite_batch_cache.view_projection_bits == view_projection_bits
            && self.static_sprite_batch_cache.textures_generation == self.textures_generation
            && self.static_sprite_batch_cache.sprite_buffer_write_gen
                == self.sprite_buffer_write_gen;

        let xy_only_particle_eligible = !presence.sprite_or_tilemap
            && sprite_batches.batches.is_empty()
            && !particle_instances.is_empty()
            && trail_strips.is_empty()
            && !presence.decal
            && !presence.pixel_sprite
            && mesh_particles.is_empty();
        let same_view_xy_key = SameViewXyKey {
            entities_ptr: entities.as_ptr() as usize,
            entities_len: entities.len(),
            exclude_view_textures,
            particles_ptr: particle_instances.as_ptr() as usize,
            particles_len: particle_instances.len(),
            view_projection_bits,
            camera_bits: view_camera_bits,
            aspect_bits: view_aspect_bits,
        };
        let same_view_xy_hit = xy_only_particle_eligible
            && self.frame_prep.same_view_xy_key == Some(same_view_xy_key)
            && self.frame_prep.same_view_particle_is_xy;
        let same_view_billboard_hit = xy_only_particle_eligible
            && self.frame_prep.same_view_xy_key == Some(same_view_xy_key)
            && !self.frame_prep.same_view_particle_is_xy;
        let static_xy_particle_lookup = StaticParticleLookup {
            view_projection_bits,
            camera_bits: view_camera_bits,
            aspect_bits: view_aspect_bits,
            textures_generation: self.textures_generation,
            buffer_write_gen: self.sprite_buffer_write_gen,
            hidden_emitters: &hidden_emitters,
            effect_surfaces: &effect_surfaces,
        };
        let static_xy_particle_hit = xy_only_particle_eligible
            && !same_view_xy_hit
            && self.static_particle_cache.is_xy_only
            && self
                .static_particle_cache
                .matches(particle_instances, &static_xy_particle_lookup);

        let billboard_only_particle_eligible = !same_view_xy_hit
            && !static_xy_particle_hit
            && !particle_instances.is_empty()
            && trail_strips.is_empty()
            && !presence.decal
            && mesh_particles.is_empty()
            && !entities.iter().any(|e| {
                e.active
                    && (e.mesh_id.is_some()
                        || e.procedural_mesh.is_some()
                        || e.terrain.is_some()
                        || e.vat_crowd.is_some()
                        || e.material_features
                            .as_deref()
                            .is_some_and(|f| material::Values::authored(f).blended()))
            });
        let static_billboard_particle_lookup = StaticParticleLookup {
            view_projection_bits,
            camera_bits: view_camera_bits,
            aspect_bits: view_aspect_bits,
            textures_generation: self.textures_generation,
            buffer_write_gen: self.particle_buffer_write_gen,
            hidden_emitters: &hidden_emitters,
            effect_surfaces: &effect_surfaces,
        };
        let static_billboard_particle_hit = billboard_only_particle_eligible
            && !same_view_billboard_hit
            && !self.static_particle_cache.is_xy_only
            && self
                .static_particle_cache
                .matches(particle_instances, &static_billboard_particle_lookup);

        let mut same_view_xy_materials_reused = false;
        let trail_needs_soft_depth;
        if static_sprite_batch_hit {
            #[cfg(test)]
            {
                self.static_sprite_batch_cache.hits += 1;
            }
            self.sprite_visibility = self.static_sprite_batch_cache.statistics;
            self.sprite_count = self.static_sprite_batch_cache.sprite_count;
            self.sprite_batch_count = self.static_sprite_batch_cache.sprite_batch_count;
            self.sprite_culled_quads = (self.sprite_visibility.culled_sprites as u32)
                .saturating_add(self.sprite_visibility.culled_tile_quads as u32);
            self.decal_receiver_visits = 0;
            self.culled_decals = 0;
            self.effects_receipts = [0, 0, 0];
            trail_scratch.vertices.clear();
            self.trail_vertex_count = 0;
            self.culled_trails = 0;
            self.trail_statistics = trails::Statistics::default();
            trail_needs_soft_depth = false;
            self.particle_count = 0;
            self.particle_culled = 0;
            self.culled_particles = 0;
            self.particle_hidden = 0;
            xy_draws.extend(self.static_sprite_batch_cache.draws.iter().map(|d| {
                trails::XyDraw::Quads(sprites::QuadBatch {
                    texture: d
                        .texture_batch_idx
                        .map(|idx| sprite_batches.batches[idx as usize].texture.as_str()),
                    surface: None,
                    normal_texture: None,
                    emissive_texture: None,
                    receiver_material: sprites::SpriteReceiverMaterial::default(),
                    linear: d.linear,
                    additive: d.additive,
                    start: d.start,
                    end: d.end,
                })
            }));
        } else if same_view_xy_hit {
            self.sprite_visibility = sprites::VisibilityStatistics::default();
            self.sprite_count = self.frame_prep.same_view_sprite_count;
            self.sprite_batch_count = self.frame_prep.same_view_sprite_batch_count;
            self.sprite_culled_quads = 0;
            self.decal_receiver_visits = 0;
            self.culled_decals = 0;
            self.effects_receipts = [0, 0, 0];
            trail_scratch.vertices.clear();
            self.trail_vertex_count = 0;
            self.culled_trails = 0;
            self.trail_statistics = trails::Statistics::default();
            trail_needs_soft_depth = false;
            let (p_count, p_culled, p_frustum, p_hidden) =
                self.frame_prep.same_view_particle_counts;
            self.particle_count = p_count;
            self.particle_culled = p_culled;
            self.culled_particles = p_frustum;
            self.particle_hidden = p_hidden;
            xy_draws.extend(self.frame_prep.same_view_xy_draws.iter().map(|d| {
                trails::XyDraw::Quads(sprites::QuadBatch {
                    texture: if d.sample_particle_idx == u32::MAX {
                        None
                    } else {
                        particle_instances[d.sample_particle_idx as usize]
                            .texture
                            .as_deref()
                    },
                    surface: d.surface_idx.map(|i| effect_surfaces[i as usize].1),
                    normal_texture: None,
                    emissive_texture: None,
                    receiver_material: sprites::SpriteReceiverMaterial::default(),
                    linear: true,
                    additive: d.additive,
                    start: d.start,
                    end: d.end,
                })
            }));
            same_view_xy_materials_reused = true;
        } else if same_view_billboard_hit {
            self.sprite_visibility = sprites::VisibilityStatistics::default();
            self.sprite_count = 0;
            self.sprite_batch_count = 0;
            self.sprite_culled_quads = 0;
            self.decal_receiver_visits = 0;
            self.culled_decals = 0;
            self.effects_receipts = [0, 0, 0];
            trail_scratch.vertices.clear();
            self.trail_vertex_count = 0;
            self.culled_trails = 0;
            self.trail_statistics = trails::Statistics::default();
            trail_needs_soft_depth = false;
            let (p_count, p_culled, p_frustum, p_hidden) =
                self.frame_prep.same_view_particle_counts;
            self.particle_count = p_count;
            self.particle_culled = p_culled;
            self.culled_particles = p_frustum;
            self.particle_hidden = p_hidden;
            same_view_xy_materials_reused = true;
        } else if static_xy_particle_hit {
            #[cfg(test)]
            {
                self.static_particle_cache.hits += 1;
            }
            self.sprite_visibility = sprites::VisibilityStatistics::default();
            self.sprite_count = self.static_particle_cache.quad_count;
            self.sprite_batch_count = self.static_particle_cache.draws.len() as u32;
            self.sprite_culled_quads = 0;
            self.decal_receiver_visits = 0;
            self.culled_decals = 0;
            self.effects_receipts = [0, 0, 0];
            trail_scratch.vertices.clear();
            self.trail_vertex_count = 0;
            self.culled_trails = 0;
            self.trail_statistics = trails::Statistics::default();
            trail_needs_soft_depth = false;
            self.particle_count = particle_instances.len();
            self.particle_culled = self.static_particle_cache.culled;
            self.culled_particles = self.static_particle_cache.frustum_culled;
            self.particle_hidden = self.static_particle_cache.hidden;
            xy_draws.extend(self.static_particle_cache.draws.iter().map(|d| {
                trails::XyDraw::Quads(sprites::QuadBatch {
                    texture: if d.sample_particle_idx == u32::MAX {
                        None
                    } else {
                        particle_instances[d.sample_particle_idx as usize]
                            .texture
                            .as_deref()
                    },
                    surface: d.surface_idx.map(|i| effect_surfaces[i as usize].1),
                    normal_texture: None,
                    emissive_texture: None,
                    receiver_material: sprites::SpriteReceiverMaterial::default(),
                    linear: true,
                    additive: d.additive,
                    start: d.start,
                    end: d.end,
                })
            }));
        } else {
            let sprite_statistics =
                if presence.sprite_or_tilemap || !sprite_batches.batches.is_empty() {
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
                                surface
                                    .map(|s| s as *const engine_model::SurfaceDefinition as usize),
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
            if !particle_instances.is_empty() && !static_billboard_particle_hit {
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
            let (trail_statistics, needs_soft) = if trail_strips.is_empty() {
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
            trail_needs_soft_depth = needs_soft;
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
            if self
                .trail_upload_cache
                .would_write(&trail_scratch.vertices, trail_resized)
            {
                if prior_view_in_encoder {
                    self.flush_open_encoder(open_encoder);
                    prior_view_in_encoder = false;
                }
                self.trail_upload_cache.write_if_changed(
                    &self.queue,
                    &self.trail_buffer,
                    &trail_scratch.vertices,
                    trail_resized,
                );
            }
            if static_billboard_particle_hit {
                #[cfg(test)]
                {
                    self.static_particle_cache.hits += 1;
                }
                self.particle_count = particle_instances.len();
                self.particle_culled = self.static_particle_cache.culled;
                self.culled_particles = self.static_particle_cache.frustum_culled;
                self.particle_hidden = self.static_particle_cache.hidden;
            } else {
                self.particle_count = particle_instances.len();
                self.particle_culled = particle_frame.culled;
                self.culled_particles = particle_frame.frustum_culled as u32;
                self.particle_hidden = particle_frame.hidden;
            }
            let particle_xy_only = xy_only_particle_eligible
                && !static_billboard_particle_hit
                && particle_frame.billboards.is_empty();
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
            let mut xy_merge_order: BorrowedVecLease<
                '_,
                trails::XyMergeEntry<'static>,
                trails::XyMergeEntry<'_>,
            > = BorrowedVecLease::new(&mut staging.containers.xy_merge_order);
            fill_xy_draws(
                &sprite_quads[..blend_count],
                &trail_chunks,
                &mut xy_draws,
                &mut xy_merge_order,
            );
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
            self.upload_sprite_quads(
                &sprite_quads,
                &xy_draws,
                &mut staging.uploads.sprites,
                open_encoder,
                &mut prior_view_in_encoder,
            );
            if static_sprite_batch_eligible {
                self.static_sprite_batch_cache.valid = true;
                self.static_sprite_batch_cache.sprite_batches_revision =
                    self.sprite_batches_revision;
                self.static_sprite_batch_cache.view_projection_bits = view_projection_bits;
                self.static_sprite_batch_cache.textures_generation = self.textures_generation;
                self.static_sprite_batch_cache.sprite_buffer_write_gen =
                    self.sprite_buffer_write_gen;
                self.static_sprite_batch_cache.statistics = self.sprite_visibility;
                self.static_sprite_batch_cache.sprite_count = self.sprite_count;
                self.static_sprite_batch_cache.sprite_batch_count = self.sprite_batch_count;
                self.static_sprite_batch_cache.draws.clear();
                for draw in xy_draws.iter() {
                    if let trails::XyDraw::Quads(batch) = draw {
                        let texture_batch_idx = batch.texture.and_then(|tex| {
                            sprite_batches
                                .batches
                                .iter()
                                .position(|b| b.texture.as_str() == tex)
                                .map(|i| i as u32)
                        });
                        self.static_sprite_batch_cache
                            .draws
                            .push(CachedSpriteBatchDraw {
                                texture_batch_idx,
                                linear: batch.linear,
                                additive: batch.additive,
                                start: batch.start,
                                end: batch.end,
                            });
                    }
                }
            } else if particle_xy_only
                && effect_surfaces.len() <= u16::MAX as usize
                && particle_instances.len() <= u32::MAX as usize
            {
                self.static_particle_cache.scratch_draws.clear();
                let mut all_mappable = true;
                for draw in xy_draws.iter() {
                    let trails::XyDraw::Quads(batch) = draw else {
                        all_mappable = false;
                        break;
                    };
                    let sample_particle_idx = match batch.texture {
                        None => u32::MAX,
                        Some(tex) => {
                            let Some(pos) = particle_instances
                                .iter()
                                .position(|p| p.texture.as_deref() == Some(tex))
                            else {
                                all_mappable = false;
                                break;
                            };
                            pos as u32
                        }
                    };
                    let surface_idx = match batch.surface {
                        None => None,
                        Some(surf) => {
                            let Some(pos) = effect_surfaces
                                .iter()
                                .position(|&(_, s)| std::ptr::eq(s, surf))
                            else {
                                all_mappable = false;
                                break;
                            };
                            Some(pos as u16)
                        }
                    };
                    self.static_particle_cache
                        .scratch_draws
                        .push(CachedParticleBatchDraw {
                            sample_particle_idx,
                            surface_idx,
                            additive: batch.additive,
                            start: batch.start,
                            end: batch.end,
                        });
                }
                if all_mappable {
                    let store_lookup = StaticParticleLookup {
                        buffer_write_gen: self.sprite_buffer_write_gen,
                        ..static_xy_particle_lookup
                    };
                    self.static_particle_cache.store_from_scratch(
                        true,
                        particle_instances,
                        &store_lookup,
                        (
                            self.sprite_count,
                            self.particle_culled,
                            self.culled_particles,
                            self.particle_hidden,
                        ),
                    );
                }
            }
        }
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
        self.morph_gpu.begin_view();
        self.morph_vertices = 0;
        self.cpu_morph_vertices = 0;
        self.lod_culled = 0;
        self.dither_skipped = 0;
        #[cfg(feature = "allocation-tracing")]
        work.stage(1);
        // Ordinary entities are already complete projections. Only mesh LOD
        // needs owned per-view substitutions; keep those alive through encoding
        // so borrowed material/entity identities cannot outlive their source.
        let has_entity_mesh_lod = presence.mesh_lod
            && entities
                .iter()
                .any(|e| e.mesh_lod.is_some() && e.instance_set.is_none());
        let retained_active = use_retained && self.retained_scene.active;
        let can_share_mesh_prep = !retained_active
            && multi_view
            && !has_entity_mesh_lod
            && !presence.lod
            && !presence.terrain
            && !presence.skin
            && !presence.morph
            && mesh_particles.is_empty();
        let mesh_key = (
            entities.as_ptr() as usize,
            entities.len(),
            exclude_view_textures,
        );
        let mesh_prep_hit = can_share_mesh_prep
            && self.frame_prep.opaque_batches_final
            && self.frame_prep.mesh_key == Some(mesh_key);
        let selected_meshes = if !retained_active && !mesh_prep_hit && has_entity_mesh_lod {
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
        let mut retained_transparent = Vec::new();
        let mut retained_overlay_indices = Vec::new();
        let mut overlay_selection: Option<selection::Selection<'_, RenderEntity>> = None;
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
        let mut retained_lease: Option<retained_scene::RetainedScene> = None;
        let mut overlay_opaque_instance_count = 0usize;
        let mut overlay_static_count = 0usize;
        let mut overlay_scene_bounds: Option<(Vec3, Vec3)> = None;
        let mut overlay_has_unbounded = false;
        let mut retained_resolve_split = 0usize;
        let (
            static_count,
            opaque_instance_end,
            opaque_batch_end,
            opaque_bounds_end,
            tail_range_start,
        ) = if retained_active {
            staging.uploads.meshes.clear();
            staging.containers.batches.clear();
            staging.containers.instance_world_bounds.clear();
            self.environment_receipts.begin_view();
            self.mesh_lod_receipts.clear();
            self.terrain_receipts.clear();
            self.ensure_retained_materials_admitted(
                &mut staging.containers.material_keys,
                open_encoder,
                &mut prior_view_in_encoder,
            )?;
            let mut ret = std::mem::take(&mut self.retained_scene);
            ret.truncate_view_transparent();
            if presence.environment {
                for (slot_idx, env_id) in &ret.environment_receipt_entries {
                    if let Some(slot) = ret.slots.get(*slot_idx)
                        && slot.active
                        && !slot.removed
                    {
                        self.environment_receipts
                            .push(&slot.id, env_id.as_deref(), None);
                    }
                }
            }
            let retained_opaque_instance_end = ret.opaque_instance_count;
            let retained_opaque_batch_end = ret.opaque_batch_count;
            retained_resolve_split = retained_opaque_batch_end;
            retained_transparent = std::mem::take(&mut ret.transparent_entries);
            retained_overlay_indices = std::mem::take(&mut ret.overlay_entity_indices);
            if !retained_transparent.is_empty() {
                let cam_eye = view_camera.eye();
                let view_direction = (view_camera.target - cam_eye).normalize();
                transparent.reserve(retained_transparent.len());
                for entry in &retained_transparent {
                    if !entry.alive {
                        continue;
                    }
                    transparent.push((
                        (entry.draw_center - cam_eye).dot(view_direction),
                        (
                            entry.geometry,
                            entry.material,
                            None,
                            None,
                            entry.instance,
                            entry.entity_id.as_str(),
                            entry.part_index,
                        ),
                    ));
                }
            }

            // Hybrid per-entity overlay: evaluate ONLY special entities (skinned hero, morph,
            // terrain, LOD, surface program, toon, outline, instance_set/burst, mesh_particles)
            // without touching the 50K retained static/dynamic entities!
            let has_overlay = !retained_overlay_indices.is_empty()
                || !mesh_particles.is_empty()
                || presence.instance_set
                || presence.instance_burst;
            let tail_range_start = if has_overlay {
                if presence.morph && prior_view_in_encoder {
                    self.flush_open_encoder(open_encoder);
                    prior_view_in_encoder = false;
                }
                let mut env_probes: BorrowedVecLease<
                    '_,
                    environment::Probe<'static>,
                    environment::Probe<'_>,
                > = BorrowedVecLease::new(&mut staging.containers.environment_probes);
                let environment = if presence.environment {
                    let env_vec = std::mem::take(&mut env_probes.active);
                    match environment::frame_with_probes(entities, env_vec) {
                        Ok(frame) => frame,
                        Err(msg) => {
                            drop(transparent);
                            drop(pending_skins);
                            drop(overlay_selection);
                            ret.transparent_entries = retained_transparent;
                            ret.overlay_entity_indices = retained_overlay_indices;
                            ret.truncate_view_transparent();
                            self.retained_scene = ret;
                            return Err(error(msg));
                        }
                    }
                } else {
                    environment::Frame::default()
                };
                let sel = overlay_selection.insert(selection::Selection::indexed(
                    entities,
                    &retained_overlay_indices,
                    |e| {
                        (has_entity_mesh_lod
                            && e.active
                            && !(exclude_view_textures && e.view_texture.is_some())
                            && e.mesh_lod.is_some()
                            && e.instance_set.is_none())
                        .then(|| self.mesh_level_selection(e))
                    },
                ));
                let collect_res = self.collect_mesh_draws(
                    sel,
                    None,
                    mesh_particles,
                    exclude_view_textures,
                    &environment,
                    &mut MeshCollectBuffers {
                        group_map: &mut staging.containers.group_map,
                        group_keys: &mut staging.containers.group_keys,
                        group_material_ids: &mut staging.containers.group_material_ids,
                        materials: &mut staging.containers.materials,
                        group_materials: &mut staging.containers.group_materials,
                        group_lists: &mut staging.containers.group_lists,
                        transparent: &mut transparent,
                        shared_transparent: None,
                        pending_skins: &mut pending_skins,
                        skin_scratch: &mut staging.containers.skin_scratch,
                        camera_frustum: camera_frustum.as_ref(),
                    },
                );
                if let Err(err) = collect_res {
                    env_probes.active = environment.into_probes();
                    drop(transparent);
                    drop(pending_skins);
                    drop(overlay_selection);
                    ret.transparent_entries = retained_transparent;
                    ret.overlay_entity_indices = retained_overlay_indices;
                    ret.truncate_view_transparent();
                    self.retained_scene = ret;
                    return Err(err);
                }
                let overlay_static = match self.build_opaque_batches(
                    entities,
                    presence,
                    &environment,
                    &mut OpaqueBatchBuffers {
                        group_keys: &staging.containers.group_keys,
                        group_material_ids: &staging.containers.group_material_ids,
                        group_materials: &staging.containers.group_materials,
                        materials: &mut staging.containers.materials,
                        group_lists: &mut staging.containers.group_lists,
                        group_order: &mut staging.containers.group_order,
                        instances: &mut staging.uploads.meshes,
                        batches: &mut staging.containers.batches,
                        instance_world_bounds: &mut staging.containers.instance_world_bounds,
                        bounds_spans: &mut staging.containers.bounds_spans,
                        lod_bucket_indices: &mut staging.containers.lod_bucket_indices,
                    },
                ) {
                    Ok(n) => n,
                    Err(err) => {
                        env_probes.active = environment.into_probes();
                        drop(transparent);
                        drop(pending_skins);
                        drop(overlay_selection);
                        ret.transparent_entries = retained_transparent;
                        ret.overlay_entity_indices = retained_overlay_indices;
                        ret.truncate_view_transparent();
                        self.retained_scene = ret;
                        return Err(err);
                    }
                };
                env_probes.active = environment.into_probes();
                overlay_static_count = overlay_static;
                overlay_opaque_instance_count = staging.uploads.meshes.len();
                let needed_tail = overlay_opaque_instance_count + transparent.len();
                let start = if !prior_view_in_encoder
                    || self.frame_prep.live_instance_end < retained_opaque_instance_end
                    || self.frame_prep.live_instance_end + needed_tail > 50_000
                {
                    if prior_view_in_encoder && needed_tail > 0 {
                        self.flush_open_encoder(open_encoder);
                        prior_view_in_encoder = false;
                    }
                    self.frame_prep.live_instance_end = retained_opaque_instance_end;
                    retained_opaque_instance_end
                } else {
                    self.frame_prep.live_instance_end
                };
                if !staging.containers.batches.is_empty() {
                    let mut omin = Vec3::splat(f32::INFINITY);
                    let mut omax = Vec3::splat(f32::NEG_INFINITY);
                    let start_u32 = start as u32;
                    for mut batch in staging.containers.batches.drain(..) {
                        if let Some((bmin, bmax)) = batch.world_bounds {
                            omin = omin.min(bmin);
                            omax = omax.max(bmax);
                        } else {
                            overlay_has_unbounded = true;
                        }
                        if batch.static_instances.is_none() {
                            batch.start += start_u32;
                            batch.end += start_u32;
                            batch.is_dynamic = true;
                        }
                        ret.render_batches.push(batch);
                    }
                    if omin.is_finite() {
                        overlay_scene_bounds = Some((omin, omax));
                    }
                }
                if !staging.containers.instance_world_bounds.is_empty() {
                    if ret.render_world_bounds.len() < start {
                        ret.render_world_bounds
                            .resize(start, (Vec3::ZERO, Vec3::ZERO));
                    }
                    ret.render_world_bounds
                        .extend_from_slice(&staging.containers.instance_world_bounds);
                    if !ret.aabb_full_upload_needed {
                        for idx in start..ret.render_world_bounds.len() {
                            ret.dirty_aabb_slots.push(idx as u32);
                        }
                    }
                }
                start
            } else {
                let view_transparent_count = transparent.len();
                if !prior_view_in_encoder
                    || self.frame_prep.live_instance_end < retained_opaque_instance_end
                    || self.frame_prep.live_instance_end + view_transparent_count > 50_000
                {
                    if prior_view_in_encoder && view_transparent_count > 0 {
                        self.flush_open_encoder(open_encoder);
                        prior_view_in_encoder = false;
                    }
                    self.frame_prep.live_instance_end = retained_opaque_instance_end;
                    retained_opaque_instance_end
                } else {
                    self.frame_prep.live_instance_end
                }
            };
            let opaque_instance_end = retained_opaque_instance_end + overlay_opaque_instance_count;
            let opaque_batch_end = ret.render_batches.len();
            let opaque_bounds_end = ret.render_world_bounds.len();
            if multi_view {
                #[cfg(test)]
                if self.frame_prep.mesh_key == Some(mesh_key) {
                    self.frame_prep.mesh_prep_hits += 1;
                } else if preserve_for_next_view {
                    self.frame_prep.mesh_key = Some(mesh_key);
                    self.frame_prep.mesh_prep_builds += 1;
                }
            }
            retained_lease = Some(ret);
            (
                overlay_static_count,
                opaque_instance_end,
                opaque_batch_end,
                opaque_bounds_end,
                tail_range_start,
            )
        } else if mesh_prep_hit {
            #[cfg(test)]
            {
                self.frame_prep.mesh_prep_hits += 1;
            }
            self.dither_skipped = self.frame_prep.dither_skipped;
            self.toon_row_clamped.set(self.frame_prep.toon_row_clamped);
            self.mesh_lod_receipts.clear();
            self.terrain_receipts.clear();
            let cam_eye = view_camera.eye();
            let view_direction = (view_camera.target - cam_eye).normalize();
            transparent.reserve(self.frame_prep.transparent_meshes.len());
            for item in &self.frame_prep.transparent_meshes {
                transparent.push((
                    (item.draw_center - cam_eye).dot(view_direction),
                    (
                        item.geometry,
                        item.material,
                        item.skin,
                        item.morph,
                        item.instance,
                        entities[item.entity_index].id.as_str(),
                        item.part_index,
                    ),
                ));
            }
            #[cfg(feature = "allocation-tracing")]
            work.stage(3);
            let opaque_instance_end = self.frame_prep.opaque_instance_end;
            let view_transparent_count = transparent.len();
            if opaque_instance_end + view_transparent_count > 50_000 {
                return Err(error(
                    "Renderer exceeds the 50,000 primitive-instance budget",
                ));
            }
            if !prior_view_in_encoder
                || self.frame_prep.live_instance_end + view_transparent_count > 50_000
            {
                if prior_view_in_encoder {
                    self.flush_open_encoder(open_encoder);
                    prior_view_in_encoder = false;
                }
                staging.uploads.meshes.truncate(opaque_instance_end);
                self.frame_prep.live_instance_end = opaque_instance_end;
            }
            let transparent_range_start = staging.uploads.meshes.len();
            (
                self.frame_prep.static_count,
                opaque_instance_end,
                self.frame_prep.opaque_batch_end,
                self.frame_prep.opaque_bounds_end,
                transparent_range_start,
            )
        } else {
            staging.uploads.meshes.clear();
            staging.containers.batches.clear();
            staging.containers.instance_world_bounds.clear();
            self.frame_prep.opaque_batches_final = false;
            self.frame_prep.scene_caster_cache = None;
            self.environment_receipts.begin_view();
            if presence.morph && prior_view_in_encoder {
                self.flush_open_encoder(open_encoder);
                prior_view_in_encoder = false;
            }
            let mut env_probes: BorrowedVecLease<
                '_,
                environment::Probe<'static>,
                environment::Probe<'_>,
            > = BorrowedVecLease::new(&mut staging.containers.environment_probes);
            let environment = if presence.environment {
                let env_vec = std::mem::take(&mut env_probes.active);
                environment::frame_with_probes(entities, env_vec).map_err(error)?
            } else {
                environment::Frame::default()
            };
            // When `can_share_mesh_prep` will reuse view 0's opaque batches on subsequent
            // views, skip serial `prepare_entity_transforms` below the parallel threshold so
            // view 0 doesn't write and re-read a 490 KiB intermediate array for a single consumer.
            let need_transform_prep = !has_entity_mesh_lod
                && (!(can_share_mesh_prep && preserve_for_next_view) || entities.len() >= 4_096);
            let prepared_storage = if need_transform_prep {
                self.prepare_entity_transforms(entities, multi_view);
                (self.prepared_transforms_key == Some((entities.as_ptr() as usize, entities.len())))
                    .then(|| std::mem::take(&mut self.prepared_transforms))
            } else {
                None
            };
            let mut shared_transparent = if can_share_mesh_prep && preserve_for_next_view {
                let mut v = std::mem::take(&mut self.frame_prep.transparent_meshes);
                v.clear();
                Some(v)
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
                    group_material_ids: &mut staging.containers.group_material_ids,
                    materials: &mut staging.containers.materials,
                    group_materials: &mut staging.containers.group_materials,
                    group_lists: &mut staging.containers.group_lists,
                    transparent: &mut transparent,
                    shared_transparent: shared_transparent.as_mut(),
                    pending_skins: &mut pending_skins,
                    skin_scratch: &mut staging.containers.skin_scratch,
                    camera_frustum: camera_frustum.as_ref(),
                },
            );
            if let Some(storage) = prepared_storage {
                self.prepared_transforms = storage;
            }
            if let Some(st) = shared_transparent {
                self.frame_prep.transparent_meshes = st;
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
                    group_material_ids: &staging.containers.group_material_ids,
                    group_materials: &staging.containers.group_materials,
                    materials: &mut staging.containers.materials,
                    group_lists: &mut staging.containers.group_lists,
                    group_order: &mut staging.containers.group_order,
                    instances: &mut staging.uploads.meshes,
                    batches: &mut staging.containers.batches,
                    instance_world_bounds: &mut staging.containers.instance_world_bounds,
                    bounds_spans: &mut staging.containers.bounds_spans,
                    lod_bucket_indices: &mut staging.containers.lod_bucket_indices,
                },
            )?;
            env_probes.active = environment.into_probes();
            let opaque_instance_end = staging.uploads.meshes.len();
            let opaque_batch_end = staging.containers.batches.len();
            let opaque_bounds_end = staging.containers.instance_world_bounds.len();
            (
                static_count,
                opaque_instance_end,
                opaque_batch_end,
                opaque_bounds_end,
                opaque_instance_end,
            )
        };
        #[cfg(feature = "allocation-tracing")]
        work.stage(4);
        let mut retained_gpu_outcome = retained_scene::RetainedGpuSyncOutcome::default();
        let view_result: Result<(), RenderError> = (|| {
            let view_transparent_mesh_count = transparent.len();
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
            if (static_billboard_particle_hit || same_view_billboard_hit) && transparent.is_empty()
            {
                let source_draws = if same_view_billboard_hit {
                    &self.frame_prep.same_view_xy_draws
                } else {
                    &self.static_particle_cache.draws
                };
                transparent_draws.extend(source_draws.iter().map(|d| {
                    TransparentDraw::Particles(sprites::QuadBatch {
                        surface: d.surface_idx.map(|i| effect_surfaces[i as usize].1),
                        normal_texture: None,
                        emissive_texture: None,
                        receiver_material: sprites::SpriteReceiverMaterial::default(),
                        texture: if d.sample_particle_idx == u32::MAX {
                            None
                        } else {
                            particle_instances[d.sample_particle_idx as usize]
                                .texture
                                .as_deref()
                        },
                        linear: true,
                        additive: d.additive,
                        start: d.start,
                        end: d.end,
                    })
                }));
                self.trail_batch_count = 0;
                self.particle_batch_count = transparent_draws.len();
            } else {
                let transparent_was_empty = transparent.is_empty();
                let (tb_batches, tb_bounds, tb_offset) = if let Some(ret) = retained_lease.as_mut()
                {
                    (
                        &mut ret.render_batches,
                        &mut ret.render_world_bounds,
                        tail_range_start as u32,
                    )
                } else {
                    (
                        &mut staging.containers.batches,
                        &mut staging.containers.instance_world_bounds,
                        0u32,
                    )
                };
                self.build_transparent_draws(
                    &mut TransparentBuildBuffers {
                        entities,
                        gpu_visible: &gpu_visible,
                        transparent: &mut transparent,
                        transparent_order: &mut transparent_order,
                        transparent_sort_order: &mut staging.containers.transparent_sort_order,
                        transparent_draws: &mut transparent_draws,
                        batches: tb_batches,
                        instances: &mut staging.uploads.meshes,
                        instance_index_offset: tb_offset,
                        materials: &mut staging.containers.materials,
                        instance_world_bounds: tb_bounds,
                        billboards: &particle_frame.billboards,
                        billboard_instances: &mut staging.uploads.billboards,
                        trail_chunks: &trail_chunks,
                        xy_draws: &xy_draws,
                        weighted,
                    },
                    open_encoder,
                    &mut prior_view_in_encoder,
                )?;
                if billboard_only_particle_eligible
                    && transparent_was_empty
                    && particle_frame.xy.is_empty()
                    && !particle_frame.billboards.is_empty()
                    && effect_surfaces.len() <= u16::MAX as usize
                    && particle_instances.len() <= u32::MAX as usize
                    && !weighted
                {
                    self.static_particle_cache.scratch_draws.clear();
                    let mut all_mappable = true;
                    for draw in transparent_draws.iter() {
                        let TransparentDraw::Particles(batch) = draw else {
                            all_mappable = false;
                            break;
                        };
                        let sample_particle_idx = match batch.texture {
                            None => u32::MAX,
                            Some(tex) => {
                                let Some(pos) = particle_instances
                                    .iter()
                                    .position(|p| p.texture.as_deref() == Some(tex))
                                else {
                                    all_mappable = false;
                                    break;
                                };
                                pos as u32
                            }
                        };
                        let surface_idx = match batch.surface {
                            None => None,
                            Some(surf) => {
                                let Some(pos) = effect_surfaces
                                    .iter()
                                    .position(|&(_, s)| std::ptr::eq(s, surf))
                                else {
                                    all_mappable = false;
                                    break;
                                };
                                Some(pos as u16)
                            }
                        };
                        self.static_particle_cache
                            .scratch_draws
                            .push(CachedParticleBatchDraw {
                                sample_particle_idx,
                                surface_idx,
                                additive: batch.additive,
                                start: batch.start,
                                end: batch.end,
                            });
                    }
                    if all_mappable {
                        let store_lookup = StaticParticleLookup {
                            buffer_write_gen: self.particle_buffer_write_gen,
                            ..static_billboard_particle_lookup
                        };
                        self.static_particle_cache.store_from_scratch(
                            false,
                            particle_instances,
                            &store_lookup,
                            (
                                staging.uploads.billboards.len() as u32,
                                self.particle_culled,
                                self.culled_particles,
                                self.particle_hidden,
                            ),
                        );
                    }
                }
            }
            #[cfg(feature = "allocation-tracing")]
            work.stage(5);
            let mesh_only_this_view = xy_draws.is_empty()
                && cutout_batches.is_empty()
                && settings.effects.is_empty()
                && !transparent_draws
                    .iter()
                    .any(|d| !matches!(d, TransparentDraw::Mesh(_)));
            if let Some(ret) = retained_lease.as_mut() {
                let has_overlay_batches = ret.render_batches.len() > retained_resolve_split
                    && (!retained_overlay_indices.is_empty()
                        || !mesh_particles.is_empty()
                        || presence.instance_set
                        || presence.instance_burst);
                if mesh_only_this_view && !has_overlay_batches {
                    for batch in &mut ret.render_batches[retained_resolve_split..] {
                        batch.material_slot = self.materials.slot(&batch.material);
                    }
                    staging
                        .containers
                        .transparent_materials
                        .resize(transparent_draws.len(), None);
                } else {
                    let (preserved, resolve_tail) =
                        ret.render_batches.split_at_mut(retained_resolve_split);
                    self.resolve_view_materials(
                        settings,
                        &mut MaterialResolveBuffers {
                            batches: resolve_tail,
                            preserved_batches: preserved,
                            instances: &mut staging.uploads.meshes,
                            instance_index_offset: tail_range_start,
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
                        open_encoder,
                        &mut prior_view_in_encoder,
                    )?;
                }
                let batch_count = ret.render_batches.len();
                self.mesh_instance_count =
                    opaque_instance_end + view_transparent_mesh_count + static_count;
                self.mesh_batch_count = batch_count;
                // Temporarily return retained_scene to upload ONLY dirty instance ranges.
                self.retained_scene = retained_lease.take().expect("retained lease");
                retained_gpu_outcome = self.upload_retained_instances(
                    &staging.uploads.meshes,
                    overlay_opaque_instance_count,
                    tail_range_start,
                    open_encoder,
                    &mut prior_view_in_encoder,
                )?;
                self.frame_prep.live_instance_end = tail_range_start + staging.uploads.meshes.len();
                retained_lease = Some(std::mem::take(&mut self.retained_scene));
            } else {
                let can_skip_mesh_materials = mesh_prep_hit
                    && self.frame_prep.mesh_only_materials
                    && mesh_only_this_view
                    && self.materials.generation() == self.frame_prep.materials_generation;
                let can_skip_same_view_xy_materials = same_view_xy_materials_reused
                    && staging.containers.batches.is_empty()
                    && cutout_batches.is_empty()
                    && settings.effects.is_empty()
                    && self.materials.generation()
                        == self.frame_prep.same_view_materials_generation
                    && ((same_view_xy_hit && transparent_draws.is_empty())
                        || (same_view_billboard_hit && xy_draws.is_empty()));
                if can_skip_mesh_materials {
                    for batch in &mut staging.containers.batches[opaque_batch_end..] {
                        batch.material_slot = self.materials.slot(&batch.material);
                    }
                    staging
                        .containers
                        .transparent_materials
                        .resize(transparent_draws.len(), None);
                } else if can_skip_same_view_xy_materials {
                    staging
                        .containers
                        .xy_materials
                        .extend_from_slice(&self.frame_prep.same_view_xy_materials);
                    staging
                        .containers
                        .transparent_materials
                        .extend_from_slice(&self.frame_prep.same_view_transparent_materials);
                    sprite_materials.extend_from_slice(&self.frame_prep.same_view_sprite_materials);
                    staging
                        .containers
                        .sprite_material_slots
                        .extend_from_slice(&self.frame_prep.same_view_sprite_material_slots);
                } else {
                    self.resolve_view_materials(
                        settings,
                        &mut MaterialResolveBuffers {
                            batches: &mut staging.containers.batches,
                            preserved_batches: &[],
                            instances: &mut staging.uploads.meshes,
                            instance_index_offset: 0,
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
                        open_encoder,
                        &mut prior_view_in_encoder,
                    )?;
                    let can_cache_same_view = preserve_for_next_view
                        && xy_only_particle_eligible
                        && staging.containers.batches.is_empty()
                        && cutout_batches.is_empty()
                        && settings.effects.is_empty()
                        && self.static_particle_cache.valid
                        && ((self.static_particle_cache.is_xy_only
                            && transparent_draws.is_empty())
                            || (!self.static_particle_cache.is_xy_only && xy_draws.is_empty()));
                    if can_cache_same_view {
                        self.frame_prep.same_view_xy_key = Some(same_view_xy_key);
                        self.frame_prep.same_view_particle_is_xy =
                            self.static_particle_cache.is_xy_only;
                        self.frame_prep.same_view_xy_draws.clear();
                        self.frame_prep
                            .same_view_xy_draws
                            .extend_from_slice(&self.static_particle_cache.draws);
                        self.frame_prep.same_view_xy_materials.clear();
                        self.frame_prep
                            .same_view_xy_materials
                            .extend_from_slice(&staging.containers.xy_materials);
                        self.frame_prep.same_view_transparent_materials.clear();
                        self.frame_prep
                            .same_view_transparent_materials
                            .extend_from_slice(&staging.containers.transparent_materials);
                        self.frame_prep.same_view_sprite_materials.clear();
                        self.frame_prep
                            .same_view_sprite_materials
                            .extend_from_slice(sprite_materials);
                        self.frame_prep.same_view_sprite_material_slots.clear();
                        self.frame_prep
                            .same_view_sprite_material_slots
                            .extend_from_slice(&staging.containers.sprite_material_slots);
                        self.frame_prep.same_view_materials_generation =
                            self.materials.generation();
                        self.frame_prep.same_view_sprite_count = self.sprite_count;
                        self.frame_prep.same_view_sprite_batch_count = self.sprite_batch_count;
                        self.frame_prep.same_view_particle_counts = (
                            self.particle_count,
                            self.particle_culled,
                            self.culled_particles,
                            self.particle_hidden,
                        );
                    }
                }
                let instances = &staging.uploads.meshes;
                let batches = &staging.containers.batches;
                if opaque_instance_end + view_transparent_mesh_count > 50_000 {
                    return Err(error(
                        "Renderer exceeds the 50,000 primitive-instance budget",
                    ));
                }
                self.mesh_instance_count =
                    opaque_instance_end + view_transparent_mesh_count + static_count;
                self.mesh_batch_count = batches.len();
                let mut instance_resized = false;
                if instances.len() > self.instance_capacity {
                    if prior_view_in_encoder {
                        self.flush_open_encoder(open_encoder);
                        prior_view_in_encoder = false;
                    }
                    self.instance_capacity = instances.len().next_power_of_two();
                    self.instance_buffer = instance_buffer(
                        &self.device,
                        self.instance_capacity,
                        self.gpu_cull.is_some(),
                    );
                    self.instance_buffer_generation =
                        self.instance_buffer_generation.wrapping_add(1);
                    instance_resized = true;
                }
                if mesh_prep_hit && !instance_resized {
                    if self.instance_upload_cache.write_tail_if_changed(
                        &self.queue,
                        &self.instance_buffer,
                        instances,
                        tail_range_start,
                        false,
                    ) {
                        self.instance_data_revision = self.instance_data_revision.wrapping_add(1);
                    }
                    self.frame_prep.live_instance_end = instances.len();
                } else {
                    if prior_view_in_encoder
                        && self
                            .instance_upload_cache
                            .would_write(instances, instance_resized)
                    {
                        self.flush_open_encoder(open_encoder);
                        prior_view_in_encoder = false;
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
                        self.opaque_instance_data_revision =
                            self.opaque_instance_data_revision.wrapping_add(1);
                        self.dynamic_opaque_instance_data_revision =
                            self.dynamic_opaque_instance_data_revision.wrapping_add(1);
                        if batches[..opaque_batch_end]
                            .iter()
                            .any(|b| !b.is_dynamic && b.static_instances.is_none())
                        {
                            self.static_opaque_instance_data_revision =
                                self.static_opaque_instance_data_revision.wrapping_add(1);
                        }
                    }
                    if can_share_mesh_prep && preserve_for_next_view && !mesh_prep_hit {
                        self.frame_prep.mesh_key = Some(mesh_key);
                        self.frame_prep.opaque_instance_end = opaque_instance_end;
                        self.frame_prep.opaque_batch_end = opaque_batch_end;
                        self.frame_prep.opaque_bounds_end = opaque_bounds_end;
                        self.frame_prep.live_instance_end = instances.len();
                        self.frame_prep.opaque_batches_final = true;
                        self.frame_prep.has_lod_chain = batches[..opaque_batch_end]
                            .iter()
                            .any(|b| b.lod_chain.is_some());
                        self.frame_prep.static_count = static_count;
                        self.frame_prep.dither_skipped = self.dither_skipped;
                        self.frame_prep.toon_row_clamped = self.toon_row_clamped.get();
                        self.frame_prep.materials_generation = self.materials.generation();
                        self.frame_prep.mesh_only_materials = mesh_only_this_view;
                        #[cfg(test)]
                        {
                            self.frame_prep.mesh_prep_builds += 1;
                        }
                    } else if mesh_prep_hit {
                        self.frame_prep.live_instance_end = instances.len();
                    }
                }
            }

            let instances = &staging.uploads.meshes;
            let (
                batches,
                world_bounds,
                dirty_aabb_slots,
                retained_instances,
                promoted_old_aabbs,
                retained_scene_bounds,
                static_bvh_token,
            ) = if let Some(ret) = retained_lease.as_ref() {
                let combined_bounds = if overlay_has_unbounded {
                    None
                } else {
                    Some(match (ret.scene_bounds(), overlay_scene_bounds) {
                        (base, None) => base,
                        ((bmin, bmax), Some((omin, omax))) => (bmin.min(omin), bmax.max(omax)),
                    })
                };
                let dirty_aabbs =
                    (!ret.aabb_full_upload_needed).then_some(ret.dirty_aabb_slots.as_slice());
                (
                    ret.render_batches.as_slice(),
                    ret.render_world_bounds.as_slice(),
                    dirty_aabbs,
                    Some((
                        ret.static_instances.as_slice(),
                        ret.dynamic_instances.as_slice(),
                        tail_range_start,
                    )),
                    ret.promoted_old_aabbs.as_slice(),
                    combined_bounds,
                    Some((
                        self.static_opaque_instance_data_revision,
                        self.static_promotion_revision,
                        ret.static_batch_count,
                    )),
                )
            } else {
                (
                    staging.containers.batches.as_slice(),
                    staging.containers.instance_world_bounds.as_slice(),
                    None,
                    None,
                    &[][..],
                    None,
                    None,
                )
            };

            self.prepare_vat_crowds(
                entities,
                exclude_view_textures,
                presence,
                open_encoder,
                &mut prior_view_in_encoder,
            )?;
            let shadow_plan = self.prepare_lighting_and_uniforms(
                entities,
                mesh_particles,
                batches,
                shadows::ViewLightingInputs {
                    exclude_view_textures,
                    presence,
                    lighting2d_active,
                    lighting2d_scratch: staging.containers.lighting2d_scratch.as_deref(),
                    retained_scene_bounds,
                },
                open_encoder,
                &mut prior_view_in_encoder,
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
            if self.line_upload_cache.would_write(lines, false) {
                if prior_view_in_encoder {
                    self.flush_open_encoder(open_encoder);
                    prior_view_in_encoder = false;
                }
                self.line_upload_cache.write_if_changed(
                    &self.queue,
                    &self.line_buffer,
                    lines,
                    false,
                );
            }
            let line_counts = OverlayLineCounts {
                grid_count,
                editor_count,
                debug_depth_end,
                total_lines: lines.len() as u32,
            };
            if !mesh_prep_hit {
                self.scene_bvh
                    .sync_partitioned(batches, world_bounds, static_bvh_token);
            }
            staging.containers.skin_shadow_frustums.clear();
            if !pending_skins.is_empty() {
                let shadow_frustums = &mut staging.containers.skin_shadow_frustums;
                if self.shadows && shadow_plan.casters {
                    shadow_frustums
                        .push(gpu_bounds::FrustumPlanes::new(shadow_plan.light_projection));
                    if shadow_plan.cascade_count == 2 {
                        shadow_frustums.push(gpu_bounds::FrustumPlanes::new(
                            shadow_plan.light_projection_far,
                        ));
                    }
                    for index in 0..self.local_shadow_faces {
                        let proj =
                            Mat4::from_cols_array_2d(&shadow_plan.local_plan.projections[index]);
                        shadow_frustums.push(gpu_bounds::FrustumPlanes::new(proj));
                    }
                }
                self.finalize_and_upload_visible_skins(
                    &pending_skins,
                    camera_frustum.as_ref(),
                    shadow_frustums,
                    &mut staging.containers.skin_scratch,
                    open_encoder,
                    &mut prior_view_in_encoder,
                )?;
            }
            self.finalize_and_upload_gpu_morphs(batches, open_encoder, &mut prior_view_in_encoder);
            self.prepare_gpu_pre_skinning(
                batches,
                !pending_skins.is_empty(),
                camera_frustum.as_ref(),
                &staging.containers.skin_shadow_frustums,
                open_encoder,
                &mut prior_view_in_encoder,
            );
            self.encode_shadow_passes(
                open_encoder,
                &mut prior_view_in_encoder,
                &shadow_plan,
                shadows::ShadowSceneData {
                    batches,
                    instances,
                    retained_instances,
                    instance_world_bounds: world_bounds,
                    dirty_aabb_slots,
                    precomputed_frustums: &staging.containers.skin_shadow_frustums,
                    promoted_old_aabbs,
                    static_promotion_only: retained_gpu_outcome.static_promotion_changed
                        && !retained_gpu_outcome.static_structural_written,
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
            let (bvh_culled_draws, bvh_culled_instances) =
                if let Some(frustum) = camera_frustum.as_ref() {
                    let culled =
                        self.scene_bvh
                            .query_camera_batches(frustum, batches, visible_opaque);
                    order_visible_opaque_batches_bucketed_with_scratch(
                        batches,
                        view_camera.eye(),
                        visible_opaque,
                        &mut staging.containers.opaque_sort_keys,
                        |geometry| {
                            self.geometry_buffer_source(geometry)
                                == GeometryBufferSource::MegaBuffer
                        },
                    );
                    culled
                } else {
                    visible_opaque.clear();
                    visible_opaque.extend(
                        batches.iter().enumerate().filter_map(|(index, batch)| {
                            (!batch.blended).then_some((index, false))
                        }),
                    );
                    (0, 0)
                };
            let hiz_depth_supported = target.depth_msaa.is_none()
                || self
                    .post_passes
                    .depth_pack
                    .as_ref()
                    .is_some_and(post::DepthPack::msaa_supported);
            self.prepare_gpu_cull(
                open_encoder,
                &mut prior_view_in_encoder,
                batches::CameraGpuCullRequest {
                    batches,
                    visible_opaque,
                    instance_world_bounds: world_bounds,
                    dirty_aabb_slots,
                    frustum: camera_frustum.as_ref(),
                    camera_eye: view_camera.eye(),
                    camera_forward: (view_camera.target - view_camera.eye()).normalize_or_zero(),
                    camera_is_perspective: view_camera.perspective,
                    has_outline_pass: target.outline.is_some(),
                    target_size: target.size,
                    hiz_depth_supported,
                },
            );
            if self.tiled_lighting_enabled() {
                let pass_samples = if target.color_msaa.is_some() { 4 } else { 1 };
                self.ensure_tiled_mesh_pipelines(
                    self.active_accumulation,
                    pass_samples,
                    weighted,
                    batches,
                );
                if prior_view_in_encoder {
                    self.flush_open_encoder(open_encoder);
                    prior_view_in_encoder = false;
                }
                let view_mat = view_camera.view_matrix();
                let base_proj = view_camera.projection_matrix(view_aspect);
                let [vx, vy, vw, vh] = self.world_viewport(target.size);
                let effective_proj = if vx == 0.
                    && vy == 0.
                    && vw == target.size[0] as f32
                    && vh == target.size[1] as f32
                {
                    base_proj
                } else {
                    let tx = (2.0 * vx + vw) / target.size[0] as f32 - 1.0;
                    let ty = 1.0 - (2.0 * vy + vh) / target.size[1] as f32;
                    Mat4::from_translation(Vec3::new(tx, ty, 0.0))
                        * Mat4::from_scale(Vec3::new(
                            vw / target.size[0] as f32,
                            vh / target.size[1] as f32,
                            1.0,
                        ))
                        * base_proj
                };
                let inv_proj = effective_proj.inverse();
                let encoder = open_encoder.get_or_insert_with(|| {
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("Scene frame"),
                        })
                });
                if let Some(mut culler) = self.tiled_culler.take() {
                    culler.dispatch(
                        &self.device,
                        &self.queue,
                        encoder,
                        crate::tiled_lighting::LightCullDispatch {
                            view: view_mat,
                            inv_projection: inv_proj,
                            viewport: target.size,
                            lights: &shadow_plan.tiled_lights,
                        },
                    );
                    self.tiled_culler = Some(culler);
                }
                self.ensure_tiled_shadow_group();
            }
            if presence.gpu_particles && prior_view_in_encoder {
                self.flush_open_encoder(open_encoder);
                prior_view_in_encoder = false;
            }
            if self.sky_settings.enabled && prior_view_in_encoder {
                let sky_params = sky::SkyParams {
                    sky: &self.sky_settings,
                    light_direction: self.light_direction,
                    light_color: self.light_color,
                    fog_sun_scatter: self.fog_sun_scatter,
                    view_projection: self.view_projection,
                    eye: self.effective_camera().eye(),
                    time_seconds: self.presentation_time,
                };
                if self.sky_pass.would_upload(&sky_params) {
                    self.flush_open_encoder(open_encoder);
                    prior_view_in_encoder = false;
                }
            }
            let _ = prior_view_in_encoder;
            let mut encoder = open_encoder.take().unwrap_or_else(|| {
                self.device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("Scene frame"),
                    })
            });
            let needs_soft_depth_post = passes::needs_soft_depth_for_post(settings, target);
            let needs_soft_depth_transparent = passes::needs_soft_depth_for_transparent(
                trail_needs_soft_depth,
                particle_instances,
                &gpu_visible,
                entities,
            );
            let visual_env = self.post_passes.visual_env;
            let grass_active = visual_env.grass.is_active();
            let water_active = visual_env.water.is_active();
            let ssr_active = visual_env.ssr.is_active();
            let volumetric_fog_active = visual_env.volumetric_fog.is_active();
            let needs_msaa_depth_resolve = target.depth_msaa.is_some()
                && (has_debug_lines || target.oit.is_some() || water_active);
            let needs_soft_depth_or_resolve = needs_soft_depth_post
                || needs_soft_depth_transparent
                || needs_msaa_depth_resolve
                || water_active
                || volumetric_fog_active;
            let use_depth_blit = self.soft_depth_blit_active(target);
            self.encode_opaque_prepass(
                &mut encoder,
                &PrepassContext {
                    target,
                    needs_soft_depth_geometry_pass: needs_soft_depth_or_resolve && !use_depth_blit,
                    batches,
                    visible_opaque,
                    instances,
                    instance_world_bounds: world_bounds,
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
                instance_world_bounds: world_bounds,
                camera_frustum: camera_frustum.as_ref(),
                transparent_draws: &transparent_draws,
                transparent_materials: &staging.containers.transparent_materials,
                sprite_materials,
                sprite_material_slots: &staging.containers.sprite_material_slots,
                weighted,
            };
            let can_merge_transparent = target.outline.is_none()
                && target.oit.is_none()
                && !(use_depth_blit && needs_soft_depth_transparent)
                && !grass_active
                && !water_active
                && !ssr_active;
            let (opaque_front_to_back_draws, mut main_culled_draws, mut main_culled_instances) =
                self.encode_lit_scene_pass(
                    &mut encoder,
                    &LitSceneContext {
                        target,
                        grid_count,
                        batches,
                        visible_opaque,
                        instances,
                        instance_world_bounds: world_bounds,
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
            let active_uniforms = if self.active_camera_slot == 0 {
                self.camera_uniforms_uploaded.as_deref()
            } else {
                self.secondary_camera_uniforms
                    .get((self.active_camera_slot - 1) as usize)
                    .and_then(|(_, _, u)| u.as_deref())
            };
            let light_view_proj = active_uniforms
                .map(|u| Mat4::from_cols_array_2d(&u.light_projection))
                .unwrap_or(Mat4::IDENTITY);
            let shadow_u_scale = active_uniforms
                .map(|u| if u.shadow_cascade[0] > 1.5 { 0.5 } else { 1.0 })
                .unwrap_or(1.0);
            let scene_format = self.active_accumulation.format();
            if grass_active {
                let (color_view, resolve_target, depth_view, sample_count) =
                    if let (Some(c_msaa), Some(d_msaa)) =
                        (target.color_msaa.as_ref(), target.depth_msaa.as_ref())
                    {
                        (c_msaa, Some(&target.scene), d_msaa, 4u32)
                    } else {
                        (&target.scene, None, &target.depth, 1u32)
                    };
                self.post_passes.grass.encode(
                    &self.device,
                    &self.queue,
                    &mut encoder,
                    &visual_env.grass,
                    &crate::grass::GrassFrameParams {
                        view_proj: self.view_projection,
                        light_view_proj,
                        eye: view_camera.eye(),
                        sun_direction: self.light_direction,
                        sun_color: self.light_color,
                        ambient_color: self.ambient,
                        time_seconds: self.presentation_time,
                        shadow_enabled: self.shadows,
                        shadow_cascade_u_scale: shadow_u_scale,
                    },
                    color_view,
                    resolve_target,
                    depth_view,
                    scene_format,
                    sample_count,
                    &self.shadow_depth,
                    &self.shadow_sampler,
                );
            }
            if use_depth_blit && needs_soft_depth_or_resolve {
                self.encode_depth_to_soft_depth_blit(
                    &mut encoder,
                    target,
                    needs_msaa_depth_resolve,
                );
            }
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
            let build_hiz_for_cull = self.active_camera_slot == 0
                && self.hi_z.enabled()
                && self.gpu_cull.as_ref().is_some_and(|c| c.enabled);
            let build_hiz_for_ssr = ssr_active && self.hi_z.supported();
            if build_hiz_for_cull || build_hiz_for_ssr {
                if build_hiz_for_ssr && !self.hi_z.enabled() {
                    self.hi_z.set_enabled(true);
                }
                if let Some(depth_msaa) = target.depth_msaa.as_ref() {
                    if hiz_depth_supported {
                        self.hi_z.build(
                            &self.device,
                            &mut encoder,
                            depth_msaa,
                            true,
                            target.size,
                            self.view_projection,
                        );
                    } else {
                        self.hi_z.invalidate();
                    }
                } else {
                    self.hi_z.build(
                        &self.device,
                        &mut encoder,
                        &target.depth,
                        false,
                        target.size,
                        self.view_projection,
                    );
                }
            }
            if ssr_active {
                let hiz_binding = self.hi_z.cull_binding(target.size);
                let hiz_mips = hiz_binding.as_ref().map_or(1, |b| b.mip_count);
                let hiz_view = hiz_binding.as_ref().map(|b| b.pyramid_view);
                self.post_passes.ssr.encode(
                    &self.device,
                    &self.queue,
                    &mut encoder,
                    &visual_env.ssr,
                    &crate::ssr::SsrFrameParams {
                        view_proj: self.view_projection,
                        view_matrix: view_camera.view_matrix(),
                        eye: view_camera.eye(),
                        sun_direction: self.light_direction,
                        sky: &self.sky_settings,
                        full_size: target.size,
                        hiz_mips,
                    },
                    &target.scene,
                    scene_format,
                    hiz_view,
                );
            }
            if water_active {
                let (ssr_view, ssr_available) = self.post_passes.ssr.reflection_view();
                self.post_passes.water.encode(
                    &self.device,
                    &self.queue,
                    &mut encoder,
                    &visual_env.water,
                    &crate::water::WaterFrameParams {
                        view_proj: self.view_projection,
                        eye: view_camera.eye(),
                        sun_direction: self.light_direction,
                        sun_color: self.light_color,
                        sky: &self.sky_settings,
                        time_seconds: self.presentation_time,
                        ssr_available,
                    },
                    &target.scene,
                    &target.depth,
                    scene_format,
                    &target.soft_depth,
                    ssr_view,
                );
            }
            if volumetric_fog_active {
                self.post_passes.volumetric_fog.encode(
                    &self.device,
                    &self.queue,
                    &mut encoder,
                    &visual_env.volumetric_fog,
                    &crate::volumetric_fog::VolumetricFogFrameParams {
                        view_proj: self.view_projection,
                        light_view_proj,
                        eye: view_camera.eye(),
                        sun_direction: self.light_direction,
                        sun_color: self.light_color,
                        shadow_enabled: self.shadows,
                        shadow_cascade_u_scale: shadow_u_scale,
                    },
                    &target.scene,
                    scene_format,
                    target.size,
                    &target.soft_depth,
                    &self.shadow_depth,
                    &self.shadow_sampler,
                );
            }
            self.encode_post_and_overlay_passes(
                &mut encoder,
                target,
                settings,
                &staging.containers.post_materials,
                &staging.containers.post_material_slots,
                line_counts,
            );
            *open_encoder = Some(encoder);
            Ok(())
        })();
        drop(transparent);
        drop(pending_skins);
        drop(overlay_selection);
        let aabbs_synced = self
            .gpu_cull
            .as_mut()
            .is_some_and(gpu_cull::GpuCuller::take_aabbs_synced);
        if let Some(mut ret) = retained_lease {
            ret.transparent_entries = retained_transparent;
            ret.overlay_entity_indices = retained_overlay_indices;
            ret.truncate_view_transparent();
            if aabbs_synced {
                ret.aabb_full_upload_needed = false;
            } else if !ret.dirty_aabb_slots.is_empty() {
                // Nothing was culled on the GPU in this view, so its AABBs are still the old ones.
                ret.aabb_full_upload_needed = true;
            }
            ret.dirty_aabb_slots.clear();
            self.retained_scene = ret;
        }
        view_result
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
        open_encoder: &mut Option<wgpu::CommandEncoder>,
        prior_view_in_encoder: &mut bool,
    ) -> Result<(), RenderError> {
        let mut uploaded = 0usize;
        let mut skipped_unchanged = 0usize;
        let mut skipped_culled = 0usize;

        let mut dirty_indices = Vec::new();
        for (index, work) in pending_skins.iter().enumerate() {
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
            dirty_indices.push(index);
        }

        if dirty_indices.len() >= skin::PARALLEL_PALETTE_RIG_THRESHOLD {
            let batch_palettes = {
                let inputs: Vec<skin::PaletteRigInput<'_>> = dirty_indices
                    .iter()
                    .map(|&idx| {
                        let work = &pending_skins[idx];
                        let render_skin = work.entity.skin.as_deref().unwrap();
                        let asset = self.assets.by_id(work.mesh_id);
                        skin::PaletteRigInput {
                            world: work.world,
                            joint_worlds: &render_skin.joint_world_matrices,
                            inv_binds: &asset.skins[work.skin_index as usize].inverse_bind_matrices,
                        }
                    })
                    .collect();
                skin::compute_palettes_batch(&inputs).map_err(error)?
            };
            for (&idx, computed) in dirty_indices.iter().zip(batch_palettes) {
                let work = &pending_skins[idx];
                let e = work.entity;
                let render_skin = e.skin.as_deref().unwrap();
                {
                    let raw_dst = self.skin_pool.slot_matrices_mut(work.slot_id);
                    for (dst, matrix) in raw_dst.iter_mut().zip(&computed.matrices) {
                        *dst = matrix.to_cols_array_2d();
                    }
                }
                if !self.skin_pool.is_validated(work.slot_id) || work.morphed {
                    let asset = self.assets.by_id(work.mesh_id);
                    for part in asset
                        .parts
                        .iter()
                        .filter(|p| e.mesh_node.is_none_or(|node| p.node == Some(node as usize)))
                    {
                        let sampled = if work.morphed && part.gpu_morph.is_none() {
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
                        skin::validate_skin(&sampled, computed.matrices.as_slice(), model)
                            .map_err(error)?;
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
        } else {
            for idx in dirty_indices {
                let work = &pending_skins[idx];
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
                        let sampled = if work.morphed && part.gpu_morph.is_none() {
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
                        skin::validate_skin(&sampled, skin_scratch.as_slice(), model)
                            .map_err(error)?;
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
        }

        if uploaded > 0 && *prior_view_in_encoder {
            self.flush_open_encoder(open_encoder);
            *prior_view_in_encoder = false;
        }
        let (bytes_uploaded, resized) = self.skin_pool.flush_dirty(&self.device, &self.queue);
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

    /// Enqueue each unique eligible visible skinned `(Geometry, skin_slot)` pair ONCE and
    /// record a single `GpuPreSkinner` compute pass BEFORE shadow, Z-prepass, outline,
    /// soft-depth, color, and transparent passes so all passes reuse the pre-skinned vertices.
    fn prepare_gpu_pre_skinning(
        &mut self,
        batches: &[Batch],
        has_pending_skins: bool,
        camera_frustum: Option<&gpu_bounds::FrustumPlanes>,
        shadow_frustums: &[gpu_bounds::FrustumPlanes],
        open_encoder: &mut Option<wgpu::CommandEncoder>,
        prior_view_in_encoder: &mut bool,
    ) {
        self.gpu_pre_skinning.begin_frame();
        self.pre_skinned_slices.clear();
        if !self.gpu_pre_skinning.is_enabled() || !has_pending_skins {
            return;
        }
        for batch in batches {
            let Some(skin_slot) = batch.skin else {
                continue;
            };
            // Keep morphed+skinned primitives on the vertex-shader skinning path so
            // morph target deltas are applied prior to skeletal blending.
            let Geometry::Asset(mesh_id, part_index) = batch.geometry else {
                continue;
            };
            if batch.morph.is_some() {
                continue;
            }
            if !self.skin_pool.is_gpu_synced(skin_slot) {
                continue;
            }
            let visible = match (camera_frustum, batch.world_bounds) {
                (None, _) | (_, None) => true,
                (Some(cam), Some((lo, hi))) => {
                    cam.intersects_aabb(lo, hi)
                        || (!batch.blended
                            && batch.casts_shadow
                            && shadow_frustums.iter().any(|f| f.intersects_aabb(lo, hi)))
                }
            };
            if !visible {
                continue;
            }
            let Ok(skin_slot_u32) = u32::try_from(skin_slot) else {
                continue;
            };
            let key = (batch.geometry, skin_slot_u32);
            if self.pre_skinned_slices.contains_key(&key) {
                continue;
            }
            let mesh = &self.assets.by_id(mesh_id).parts[part_index];
            let Some(src_buffer) = mesh.vertices.as_ref() else {
                continue;
            };
            if !src_buffer.usage().contains(wgpu::BufferUsages::STORAGE) {
                continue;
            }
            let Ok(vertex_count) = u32::try_from(mesh.vertex_count()) else {
                continue;
            };
            if vertex_count == 0 {
                continue;
            }
            let palette = self.skin_pool.slot_matrices(skin_slot);
            if let Some(slice) =
                self.gpu_pre_skinning
                    .enqueue_mesh(src_buffer, 0, vertex_count, palette)
            {
                self.pre_skinned_slices.insert(key, slice);
            }
        }
        if self.gpu_pre_skinning.pending_dispatch_count() == 0 {
            self.pre_skinned_slices.clear();
            return;
        }
        if *prior_view_in_encoder {
            self.flush_open_encoder(open_encoder);
            *prior_view_in_encoder = false;
        }
        let encoder = open_encoder.get_or_insert_with(|| {
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Scene frame"),
                })
        });
        let recorded = self
            .gpu_pre_skinning
            .record_pass(&self.device, &self.queue, encoder);
        if recorded == 0 || self.gpu_pre_skinning.deformed_buffer().is_none() {
            self.pre_skinned_slices.clear();
        }
    }

    fn finalize_and_upload_gpu_morphs(
        &mut self,
        batches: &[Batch],
        open_encoder: &mut Option<wgpu::CommandEncoder>,
        prior_view_in_encoder: &mut bool,
    ) {
        if *prior_view_in_encoder && self.morph_gpu.has_pending_writes() {
            self.flush_open_encoder(open_encoder);
            *prior_view_in_encoder = false;
        }
        let flush = self.morph_gpu.flush(
            &self.device,
            &self.queue,
            &self.skin_layout,
            self.skin_pool.buffer(),
            self.skin_pool.buffer_generation(),
            skin::MAX_PALETTE_BYTES as u64,
        );
        if flush.data_changed {
            self.morph_data_revision = self.morph_data_revision.wrapping_add(1);
        }
        if flush.bind_groups_rebuilt {
            self.morph_pool_generation = self.morph_pool_generation.wrapping_add(1);
        }
        for batch in batches {
            if batch.morph.is_some()
                && let Geometry::Asset(mesh_id, part_index) = batch.geometry
                && let Some(table) = &self.assets.by_id(mesh_id).parts[part_index].gpu_morph
            {
                self.morph_gpu.ensure_table_bind_group(
                    &self.device,
                    &self.skin_layout,
                    self.skin_pool.buffer(),
                    skin::MAX_PALETTE_BYTES as u64,
                    table,
                );
            }
        }
    }

    fn prepare_vat_crowds(
        &mut self,
        entities: &[RenderEntity],
        exclude_view_textures: bool,
        presence: EntityPresence,
        open_encoder: &mut Option<wgpu::CommandEncoder>,
        prior_view_in_encoder: &mut bool,
    ) -> Result<(), RenderError> {
        self.vat_prepared_draws.clear();
        self.vat_shadow_bounds = None;
        if !presence.vat_crowd || self.vat_atlases.is_empty() {
            if self.vat_shadow_last_hash != 0 {
                self.vat_shadow_last_hash = 0;
                self.vat_shadow_revision = self.vat_shadow_revision.wrapping_add(1);
            }
            return Ok(());
        }
        let mut shadow_min = Vec3::splat(f32::INFINITY);
        let mut shadow_max = Vec3::splat(f32::NEG_INFINITY);
        let mut shadow_hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut any_shadow_caster = false;
        let mut pool_slot = 0usize;
        let time = self.presentation_time;

        for e in entities {
            if !e.active || (exclude_view_textures && e.view_texture.is_some()) {
                continue;
            }
            let Some(crowd) = e.vat_crowd.as_deref() else {
                continue;
            };
            let Some(loaded) = self.vat_atlases.get(&crowd.atlas_asset) else {
                continue;
            };
            let entity_world = entity_matrix(e);
            let (local_min, local_max) = loaded.local_bounds;
            self.vat_instance_scratch.clear();
            self.vat_instance_scratch.reserve(crowd.instances.len());
            for entry in &crowd.instances {
                if !entry.visible {
                    continue;
                }
                let clip = loaded.clips.get(entry.clip_index as usize).ok_or_else(|| {
                    error(format!(
                        "VAT crowd entity '{}' clip_index {} out of bounds (atlas '{}' has {} clips)",
                        e.id,
                        entry.clip_index,
                        crowd.atlas_asset,
                        loaded.clips.len()
                    ))
                })?;
                let local = Mat4::from_scale_rotation_translation(
                    Vec3::from_array(entry.scale),
                    glam::Quat::from_array(entry.rotation),
                    Vec3::from_array(entry.translation),
                );
                let model = entity_world * local;
                let duration = (clip.frame_count as f32) / clip.fps;
                let phase = if entry.speed != 0.0 && time != 0.0 && duration > 0.0 {
                    entry.phase + (time * entry.speed) / duration
                } else {
                    entry.phase
                };
                let inst = crate::vat::VatCrowdInstance::new(
                    model,
                    clip.row_offset,
                    clip.frame_count,
                    phase,
                    entry.tint,
                )
                .with_looping(clip.looping);
                if crowd.cast_shadows {
                    any_shadow_caster = true;
                    for corner in corners(local_min, local_max) {
                        let p = model.transform_point3(corner);
                        shadow_min = shadow_min.min(p);
                        shadow_max = shadow_max.max(p);
                    }
                    for &byte in bytemuck::bytes_of(&inst) {
                        shadow_hash ^= u64::from(byte);
                        shadow_hash = shadow_hash.wrapping_mul(0x0000_0100_0000_01b3);
                    }
                }
                self.vat_instance_scratch.push(inst);
            }
            if self.vat_instance_scratch.is_empty() {
                continue;
            }
            if *prior_view_in_encoder {
                self.flush_open_encoder(open_encoder);
                *prior_view_in_encoder = false;
            }
            let Some(pipeline) = self.vat_pipeline.as_ref() else {
                continue;
            };
            if pool_slot < self.vat_instance_pool.len() {
                pipeline.update_instances(
                    &self.device,
                    &self.queue,
                    &mut self.vat_instance_pool[pool_slot],
                    &self.vat_instance_scratch,
                );
            } else {
                let buf = pipeline.upload_instances(&self.device, &self.vat_instance_scratch);
                self.vat_instance_pool.push(buf);
            }
            let instance_count = self.vat_instance_scratch.len() as u32;
            self.vat_prepared_draws.push(PreparedVatCrowdDraw {
                atlas_id: crowd.atlas_asset.clone(),
                pool_slot,
                instance_count,
                cast_shadows: crowd.cast_shadows,
            });
            pool_slot += 1;
        }
        if any_shadow_caster && shadow_min.is_finite() && shadow_max.is_finite() {
            self.vat_shadow_bounds = Some((shadow_min, shadow_max));
            let final_hash = shadow_hash.max(1);
            if self.vat_shadow_last_hash != final_hash {
                self.vat_shadow_last_hash = final_hash;
                self.vat_shadow_revision = self.vat_shadow_revision.wrapping_add(1);
            }
        } else if self.vat_shadow_last_hash != 0 {
            self.vat_shadow_last_hash = 0;
            self.vat_shadow_revision = self.vat_shadow_revision.wrapping_add(1);
        }
        Ok(())
    }

    /// Configure all 4 opt-in AAA visual environment passes (all disabled by default).
    pub fn set_visual_environment_config(
        &mut self,
        config: engine_model::VisualEnvironmentConfig,
    ) -> Result<(), RenderError> {
        config.validate().map_err(error)?;
        if config.volumetric_fog != self.post_passes.visual_env.volumetric_fog {
            self.post_passes.volumetric_fog.reset_history();
        }
        self.post_passes.visual_env = config;
        Ok(())
    }

    pub fn visual_environment_config(&self) -> &engine_model::VisualEnvironmentConfig {
        &self.post_passes.visual_env
    }

    pub fn set_volumetric_fog_config(
        &mut self,
        config: engine_model::VolumetricFogConfig,
    ) -> Result<(), RenderError> {
        config.validate().map_err(error)?;
        self.post_passes.volumetric_fog.reset_history();
        self.post_passes.visual_env.volumetric_fog = config;
        Ok(())
    }

    pub fn volumetric_fog_config(&self) -> &engine_model::VolumetricFogConfig {
        &self.post_passes.visual_env.volumetric_fog
    }

    pub fn volumetric_fog_stats(&self) -> crate::volumetric_fog::VolumetricFogStats {
        self.post_passes.volumetric_fog.stats()
    }

    pub fn set_ssr_config(&mut self, config: engine_model::SsrConfig) -> Result<(), RenderError> {
        config.validate().map_err(error)?;
        self.post_passes.visual_env.ssr = config;
        Ok(())
    }

    pub fn ssr_config(&self) -> &engine_model::SsrConfig {
        &self.post_passes.visual_env.ssr
    }

    pub fn ssr_stats(&self) -> crate::ssr::SsrStats {
        self.post_passes.ssr.stats()
    }

    pub fn set_water_surface_config(
        &mut self,
        config: engine_model::WaterSurfaceConfig,
    ) -> Result<(), RenderError> {
        config.validate().map_err(error)?;
        self.post_passes.visual_env.water = config;
        Ok(())
    }

    pub fn water_surface_config(&self) -> &engine_model::WaterSurfaceConfig {
        &self.post_passes.visual_env.water
    }

    pub fn water_stats(&self) -> crate::water::WaterStats {
        self.post_passes.water.stats()
    }

    pub fn set_grass_scatter_config(
        &mut self,
        config: engine_model::GrassScatterConfig,
    ) -> Result<(), RenderError> {
        config.validate().map_err(error)?;
        self.post_passes.visual_env.grass = config;
        Ok(())
    }

    pub fn grass_scatter_config(&self) -> &engine_model::GrassScatterConfig {
        &self.post_passes.visual_env.grass
    }

    pub fn grass_stats(&self) -> crate::grass::GrassStats {
        self.post_passes.grass.stats()
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod visual_env_integration_tests {
    use super::*;

    fn box_entity(
        id: &str,
        pos: [f32; 3],
        scale: [f32; 3],
        color: [f32; 3],
    ) -> engine_core::RenderEntity {
        engine_core::RenderEntity {
            id: id.to_owned(),
            label: id.to_owned(),
            kind: "box".to_owned(),
            role: "decoration".to_owned(),
            active: true,
            color,
            roughness: 0.2,
            metallic: 0.1,
            material_override: false,
            translation: pos,
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale,
            world_matrix: None,
            color_texture: None,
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
    }

    #[test]
    fn scene_renderer_visual_env_is_bit_identical_when_disabled_and_renders_all_four_features() {
        let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([96, 96]))
        else {
            return;
        };
        let entities = vec![
            box_entity(
                "ground",
                [0.0, -0.6, 0.0],
                [20.0, 0.4, 20.0],
                [0.22, 0.24, 0.28],
            ),
            box_entity(
                "pillar",
                [-2.2, 1.5, -1.0],
                [1.4, 3.0, 1.4],
                [0.85, 0.22, 0.16],
            ),
            box_entity(
                "beacon",
                [2.0, 1.5, -2.5],
                [2.4, 3.0, 0.6],
                [0.95, 0.12, 0.08],
            ),
        ];

        renderer.draw_entities(&entities, &[]).unwrap();
        let baseline = renderer.capture_rgba().unwrap().rgba;

        let diff_count = |a: &[u8], b: &[u8]| -> usize {
            a.as_chunks::<4>()
                .0
                .iter()
                .zip(b.as_chunks::<4>().0.iter())
                .filter(|(p, q)| {
                    p[0].abs_diff(q[0]) > 2 || p[1].abs_diff(q[1]) > 2 || p[2].abs_diff(q[2]) > 2
                })
                .count()
        };

        // 1. Procedural Grass Scatter
        renderer
            .set_grass_scatter_config(engine_model::GrassScatterConfig {
                enabled: true,
                bounds_min: [-6.0, -0.4, -6.0],
                bounds_max: [6.0, -0.4, 6.0],
                density: 40.0,
                max_blades: 4096,
                blade_height: 0.85,
                blade_width: 0.14,
                ..Default::default()
            })
            .unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        let grass_rgba = renderer.capture_rgba().unwrap().rgba;
        assert!(renderer.grass_stats().enabled);
        assert!(renderer.grass_stats().blade_instances > 1000);
        assert!(
            diff_count(&baseline, &grass_rgba) > 200,
            "Procedural grass scatter must visibly alter rendered scene"
        );
        renderer
            .set_grass_scatter_config(engine_model::GrassScatterConfig::default())
            .unwrap();

        // 2. Procedural Water Surface
        renderer
            .set_water_surface_config(engine_model::WaterSurfaceConfig {
                enabled: true,
                center: [0.0, 0.15, 0.0],
                size: [18.0, 18.0],
                subdivisions: 24,
                wave_amplitude: 0.14,
                foam_depth: 0.9,
                foam_intensity: 1.0,
                ..Default::default()
            })
            .unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        let water_rgba = renderer.capture_rgba().unwrap().rgba;
        assert!(renderer.water_stats().enabled);
        assert!(
            diff_count(&baseline, &water_rgba) > 300,
            "Procedural water surface must visibly alter rendered scene"
        );
        renderer
            .set_water_surface_config(engine_model::WaterSurfaceConfig::default())
            .unwrap();

        // 3. Hi-Z Screen-Space Reflections
        renderer
            .set_ssr_config(engine_model::SsrConfig {
                enabled: true,
                max_distance: 25.0,
                max_steps: 48,
                thickness: 0.6,
                intensity: 1.4,
                surface_roughness: 0.08,
                ..Default::default()
            })
            .unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        let ssr_rgba = renderer.capture_rgba().unwrap().rgba;
        if renderer.ssr_stats().supported {
            assert!(renderer.ssr_stats().active_last_frame);
            assert!(
                diff_count(&baseline, &ssr_rgba) > 20,
                "Hi-Z SSR must visibly reflect geometry in the scene"
            );
        }
        renderer
            .set_ssr_config(engine_model::SsrConfig::default())
            .unwrap();

        // 4. Volumetric Fog & Directional God-Rays
        renderer
            .set_volumetric_fog_config(engine_model::VolumetricFogConfig {
                enabled: true,
                density: 0.08,
                scattering: 2.0,
                anisotropy: 0.65,
                max_distance: 40.0,
                steps: 24,
                temporal_blend: 0.0,
                ..Default::default()
            })
            .unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        let fog_rgba = renderer.capture_rgba().unwrap().rgba;
        assert!(renderer.volumetric_fog_stats().enabled);
        assert!(
            diff_count(&baseline, &fog_rgba) > 500,
            "Volumetric fog must visibly scatter light across the scene"
        );

        // 5. All 4 enabled simultaneously (combined pipeline stress check)
        renderer
            .set_visual_environment_config(engine_model::VisualEnvironmentConfig {
                volumetric_fog: engine_model::VolumetricFogConfig {
                    enabled: true,
                    density: 0.04,
                    ..Default::default()
                },
                ssr: engine_model::SsrConfig {
                    enabled: true,
                    ..Default::default()
                },
                water: engine_model::WaterSurfaceConfig {
                    enabled: true,
                    center: [0.0, 0.1, 0.0],
                    size: [18.0, 18.0],
                    subdivisions: 16,
                    ..Default::default()
                },
                grass: engine_model::GrassScatterConfig {
                    enabled: true,
                    bounds_min: [-5.0, -0.4, -5.0],
                    bounds_max: [5.0, -0.4, 5.0],
                    density: 24.0,
                    max_blades: 2048,
                    ..Default::default()
                },
            })
            .unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        let combined_rgba = renderer.capture_rgba().unwrap().rgba;
        assert!(diff_count(&baseline, &combined_rgba) > 500);

        // 6. Disabling all 4 returns to 100% bit-identical baseline output!
        renderer
            .set_visual_environment_config(engine_model::VisualEnvironmentConfig::default())
            .unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        let restored = renderer.capture_rgba().unwrap().rgba;
        assert_eq!(
            baseline, restored,
            "Disabling all 4 opt-in visual features must restore 100% bit-identical baseline frame"
        );
    }
}
