//! Per-frame multi-view scene drawing, composition, and frame presentation.
use super::*;

enum AcquiredOutput {
    Ready {
        frame: Option<wgpu::SurfaceTexture>,
        view: wgpu::TextureView,
    },
    SkipFrame,
}

impl SceneRenderer {
    fn acquire_output_target(&self) -> Result<AcquiredOutput, RenderError> {
        let frame = if let Some(surface) = &self.surface {
            Some(match surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(frame)
                | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
                wgpu::CurrentSurfaceTexture::Outdated => {
                    surface.configure(&self.device, &self.config);
                    return Ok(AcquiredOutput::SkipFrame);
                }
                wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                    return Ok(AcquiredOutput::SkipFrame);
                }
                wgpu::CurrentSurfaceTexture::Lost => {
                    return Err(self.surface_lost());
                }
                wgpu::CurrentSurfaceTexture::Validation => {
                    return Err(error("GPU surface validation failed"));
                }
            })
        } else {
            None
        };
        let view = if let Some(frame) = &frame {
            frame.texture.create_view(&Default::default())
        } else {
            #[cfg(not(target_arch = "wasm32"))]
            {
                match self.offscreen_output.as_ref() {
                    Some(output) => output.clone(),
                    None => {
                        return Err(error("Missing offscreen output"));
                    }
                }
            }
            #[cfg(target_arch = "wasm32")]
            {
                return Err(error("Browser renderer requires a surface"));
            }
        };
        Ok(AcquiredOutput::Ready { frame, view })
    }

    pub fn draw_entities(
        &mut self,
        entities: &[RenderEntity],
        particles: &[engine_features::ParticleRenderInstance],
    ) -> Result<(), RenderError> {
        self.draw_entities_with_trails(entities, particles, &[])
    }

    /// Synchronize the persistent retained GPU scene from `&[RenderEntity]` with optional
    /// exact `dirty_indices` (`None` = automatic sparse transform diff, `Some(indices)` =
    /// O(K) update touching only dirty indices and skipping static scans).
    pub fn sync_retained_scene(
        &mut self,
        world_epoch: u64,
        entities: &[RenderEntity],
        dirty_indices: Option<&[usize]>,
    ) -> Result<(), RenderError> {
        if let Some(message) = self.lost_message() {
            return Err(error(message));
        }
        let presence =
            self.resolve_presence_with_hint(Some((world_epoch, 0)), entities, dirty_indices);
        if presence.environment {
            self.ensure_scene_environments_ready(entities)?;
        }
        self.sync_retained_from_entities(
            Some((world_epoch, 0)),
            entities,
            dirty_indices,
            presence,
        )?;
        Ok(())
    }

    /// Draw the currently synchronized persistent retained GPU scene (`sync_retained_scene`
    /// or `begin_retained_delta` / `upsert_retained_entity` / `update_retained_transform` /
    /// `remove_retained_entity`) without rescanning or passing the full `&[RenderEntity]` slice.
    pub fn draw_retained_scene(
        &mut self,
        particles: &[engine_features::ParticleRenderInstance],
        trails: &[engine_features::TrailRenderStrip],
    ) -> Result<(), RenderError> {
        if let Some(message) = self.lost_message() {
            return Err(error(message));
        }
        if !self.retained_scene.active {
            return Err(error(
                "Retained scene is not populated; call sync_retained_scene or upsert_retained_entity first",
            ));
        }
        if self.retained_scene.explicit_mode {
            self.finalize_explicit_retained();
        }
        self.texture_lru_clock = self.texture_lru_clock.wrapping_add(1).max(1);
        let aux_entities = std::mem::take(&mut self.retained_scene.auxiliary_entities);
        let presence = EntityPresence::scan(&aux_entities);
        let mut surface_cache = std::mem::take(&mut self.surface_cache);
        surface_cache.clear();
        let has_vertex_program = match self.validate_environment_cached(
            &aux_entities,
            presence,
            Some(&mut surface_cache),
        ) {
            Ok(has_vertex) => has_vertex,
            Err(err) => {
                surface_cache.clear();
                self.surface_cache = surface_cache;
                self.retained_scene.auxiliary_entities = aux_entities;
                return Err(err);
            }
        };
        self.surface_cache = surface_cache;
        if presence.environment
            && let Err(err) = self.ensure_scene_environments_ready(&aux_entities)
        {
            self.retained_scene.auxiliary_entities = aux_entities;
            return Err(err);
        }
        self.prepared_transforms_key = None;
        self.frame_lights = None;
        self.frame_prep.clear();
        self.gpu_pre_skinning.begin_frame();
        self.pre_skinned_slices.clear();
        self.cpu_staging.clear_preserved_meshes();
        self.view_containers.recycle();
        let result = self.draw_entities_with_trails_inner(
            &aux_entities,
            particles,
            trails,
            presence,
            has_vertex_program,
            true,
        );
        self.retained_scene.auxiliary_entities = aux_entities;
        self.prepared_transforms_key = None;
        self.frame_lights = None;
        self.frame_prep.clear();
        self.pre_skinned_slices.clear();
        self.cpu_staging.clear_preserved_meshes();
        self.view_containers.recycle();
        if self.prepared_transforms.capacity() * std::mem::size_of::<PreparedTransform>()
            > staging::PER_BUFFER_LIMIT
        {
            self.prepared_transforms = Vec::new();
        }
        self.surface_cache.clear();
        result
    }

    /// Host bridge entry point (used by `engine_desktop`) that forwards `EngineWorld`'s
    /// `(world_epoch, topology_epoch)` and optional exact `dirty_indices` to the internal
    /// `RetainedScene` while remaining 100% transparent to games and agents.
    pub fn draw_entities_with_trails_hint(
        &mut self,
        world_epoch: u64,
        topology_epoch: u64,
        entities: &[RenderEntity],
        dirty_indices: Option<&[usize]>,
        particles: &[engine_features::ParticleRenderInstance],
        trails: &[engine_features::TrailRenderStrip],
    ) -> Result<(), RenderError> {
        self.draw_entities_with_trails_entry(
            Some((world_epoch, topology_epoch)),
            entities,
            dirty_indices,
            particles,
            trails,
        )
    }

    pub fn draw_entities_with_trails(
        &mut self,
        entities: &[RenderEntity],
        particles: &[engine_features::ParticleRenderInstance],
        trails: &[engine_features::TrailRenderStrip],
    ) -> Result<(), RenderError> {
        self.draw_entities_with_trails_entry(None, entities, None, particles, trails)
    }

    /// Draw entities together with CPU `ParticleEmitter`s directly from `world`:
    /// - On native/WebGPU, eligible non-colliding standard billboard `ParticleEmitter`s
    ///   auto-offload straight to GPU compute (~5.8 KiB/emitter, zero CPU billboard uploads).
    /// - On WebGL2 or for colliding/XY/>8-key/>64-cohort emitters, particles emit directly
    ///   as compact 48-byte GPU instances from `ParticlePool::cohorts` with zero per-particle
    ///   `String` clones and zero intermediate 176B/160B temporary Vecs.
    /// - Mesh particles and custom fragment surface-program emitters seamlessly fall back
    ///   to the existing mesh/surface pipeline.
    pub fn draw_entities_with_world_particles(
        &mut self,
        entities: &[RenderEntity],
        world: &engine_core::EngineWorld,
        trails: &[engine_features::TrailRenderStrip],
    ) -> Result<(), RenderError> {
        self.draw_entities_with_world_particles_hint(None, entities, None, world, trails)
    }

    pub fn draw_entities_with_world_particles_hint(
        &mut self,
        world_epoch: Option<(u64, u64)>,
        entities: &[RenderEntity],
        dirty_indices: Option<&[usize]>,
        world: &engine_core::EngineWorld,
        trails: &[engine_features::TrailRenderStrip],
    ) -> Result<(), RenderError> {
        let (legacy_particles, has_soft_depth) =
            self.prepare_world_particles_for_frame(entities, world)?;
        struct SoftDepthGuard(bool);
        impl Drop for SoftDepthGuard {
            fn drop(&mut self) {
                gpu_particles::set_world_particles_soft_depth(self.0);
            }
        }
        let _soft_guard = SoftDepthGuard(gpu_particles::set_world_particles_soft_depth(
            has_soft_depth,
        ));
        let result = self.draw_entities_with_trails_entry(
            world_epoch,
            entities,
            dirty_indices,
            &legacy_particles,
            trails,
        );
        self.finish_world_particles_frame();
        result
    }

    fn resolve_presence_with_hint(
        &self,
        world_epoch: Option<(u64, u64)>,
        entities: &[RenderEntity],
        dirty_indices: Option<&[usize]>,
    ) -> EntityPresence {
        if let (Some((we, te)), Some(dirty)) = (world_epoch, dirty_indices)
            && self.retained_scene.enabled
            && self.retained_scene.active
            && !self.retained_scene.explicit_mode
            && self.retained_scene.has_world_epochs
            && self.retained_scene.world_epoch == we
            && self.retained_scene.topology_epoch == te
            && self.retained_scene.source_len == entities.len()
        {
            let dirty_has_special = dirty.iter().any(|&idx| {
                entities.get(idx).is_none_or(|e| {
                    e.lod.is_some()
                        || e.mesh_lod.is_some()
                        || e.skin.is_some()
                        || e.morph_weights.is_some()
                        || e.debug_draw.is_some()
                        || e.gpu_particle_emitter.is_some()
                        || e.gpu_particle_state.is_some()
                        || e.procedural_mesh.is_some()
                        || e.terrain.is_some()
                        || e.render_pipeline.is_some()
                        || e.view_texture.is_some()
                        || e.decal.is_some()
                        || e.instance_set.is_some()
                        || e.instance_burst.is_some()
                        || e.vat_crowd.is_some()
                        || e.light.is_some()
                        || e.light2d.is_some()
                        || e.light2d_environment.is_some()
                        || e.light2d_occluder.is_some()
                        || e.light2d_receiver.is_some()
                        || e.sprite.is_some()
                        || e.tilemap.is_some()
                        || e.sprite_skin.is_some()
                        || e.environment_lighting.is_some()
                        || e.reflection_probe.is_some()
                        || e.lightmap.is_some()
                        || e.surface.is_some()
                        || e.pixel_snap.is_some()
                        || e.material_features.as_deref().is_some_and(|f| {
                            f.outline.is_some()
                                || f.toon.is_some()
                                || f.shading == engine_model::MaterialShading::Toon
                        })
                })
            });
            if !dirty_has_special {
                return self.retained_scene.cached_presence;
            }
        }
        EntityPresence::scan(entities)
    }

    fn draw_entities_with_trails_entry(
        &mut self,
        world_epoch: Option<(u64, u64)>,
        entities: &[RenderEntity],
        dirty_indices: Option<&[usize]>,
        particles: &[engine_features::ParticleRenderInstance],
        trails: &[engine_features::TrailRenderStrip],
    ) -> Result<(), RenderError> {
        // A lost device draws nothing; the host replaces the renderer.
        if let Some(message) = self.lost_message() {
            return Err(error(message));
        }
        self.texture_lru_clock = self.texture_lru_clock.wrapping_add(1).max(1);
        let presence = self.resolve_presence_with_hint(world_epoch, entities, dirty_indices);
        let mut surface_cache = std::mem::take(&mut self.surface_cache);
        surface_cache.clear();
        let has_vertex_program =
            match self.validate_environment_cached(entities, presence, Some(&mut surface_cache)) {
                Ok(has_vertex) => has_vertex,
                Err(err) => {
                    surface_cache.clear();
                    self.surface_cache = surface_cache;
                    return Err(err);
                }
            };
        self.surface_cache = surface_cache;
        if presence.environment {
            self.ensure_scene_environments_ready(entities)?;
        }
        let use_retained =
            self.sync_retained_from_entities(world_epoch, entities, dirty_indices, presence)?;
        self.prepared_transforms_key = None;
        self.frame_lights = None;
        self.frame_prep.clear();
        self.gpu_pre_skinning.begin_frame();
        self.pre_skinned_slices.clear();
        self.cpu_staging.clear_preserved_meshes();
        self.view_containers.recycle();
        let result = self.draw_entities_with_trails_inner(
            entities,
            particles,
            trails,
            presence,
            has_vertex_program,
            use_retained,
        );
        self.prepared_transforms_key = None;
        self.frame_lights = None;
        self.frame_prep.clear();
        self.pre_skinned_slices.clear();
        self.cpu_staging.clear_preserved_meshes();
        self.view_containers.recycle();
        if self.prepared_transforms.capacity() * std::mem::size_of::<PreparedTransform>()
            > staging::PER_BUFFER_LIMIT
        {
            self.prepared_transforms = Vec::new();
        }
        self.surface_cache.clear();
        result
    }
    fn draw_entities_with_trails_inner(
        &mut self,
        entities: &[RenderEntity],
        particles: &[engine_features::ParticleRenderInstance],
        trails: &[engine_features::TrailRenderStrip],
        presence: EntityPresence,
        has_vertex_program: bool,
        use_retained: bool,
    ) -> Result<(), RenderError> {
        if (!particles.is_empty() || !trails.is_empty()) && presence.surface {
            let has_mesh_particles = particles.iter().any(|p| p.mesh.is_some());
            if has_mesh_particles || has_vertex_program {
                let mut effect_owners: BorrowedVecLease<'_, &'static str, &str> =
                    BorrowedVecLease::new(&mut self.view_containers.hidden_emitters);
                effect_owners.extend(
                    particles
                        .iter()
                        .map(|p| p.emitter.as_str())
                        .chain(trails.iter().map(|t| t.emitter.as_str())),
                );
                effect_owners.sort_unstable();
                effect_owners.dedup();
                let mut mesh_owners: BorrowedVecLease<'_, &'static str, &str> =
                    BorrowedVecLease::new(&mut self.view_containers.gpu_visible);
                if has_mesh_particles {
                    mesh_owners.extend(
                        particles
                            .iter()
                            .filter(|p| p.mesh.is_some())
                            .map(|p| p.emitter.as_str()),
                    );
                    mesh_owners.sort_unstable();
                    mesh_owners.dedup();
                }
                for entity in entities
                    .iter()
                    .filter(|e| effect_owners.binary_search(&e.id.as_str()).is_ok())
                {
                    if let Some(surface) = entity.surface.as_deref() {
                        let is_vertex = self
                            .surface_cache
                            .get(&(surface as *const engine_model::SurfaceDefinition as usize))
                            .is_some_and(|r| r.has_vertex);
                        if is_vertex || mesh_owners.binary_search(&entity.id.as_str()).is_ok() {
                            return Err(error(
                                "Effect surface programs require CPU quads/trails and fragment-only programs",
                            ));
                        }
                    }
                }
            }
        }
        if presence.mesh_lod {
            for e in entities {
                if let Some(lod) = &e.mesh_lod {
                    lod.validate().map_err(error)?;
                }
            }
        }
        let frame_debug = if presence.debug_draw {
            debug::extract(entities).map_err(error)?
        } else {
            debug::Frame::default()
        };
        if presence.gpu_particles || presence.gpu_particle_state {
            self.prepare_gpu_particles(entities)?;
        } else if self.gpu_particles_population != "{}" {
            self.gpu_particles_population.clear();
            self.gpu_particles_population.push_str("{}");
        }
        if presence.procedural_mesh || !self.procedural_meshes.is_empty() {
            self.prepare_procedural(entities)?;
        }
        let prepared_terrain_keys = if presence.terrain || !self.terrain_meshes.is_empty() {
            self.prepare_terrain(entities)?
        } else {
            BTreeSet::new()
        };
        let config = self.selected_render_config_with_presence(entities, presence)?;
        let hdr = post::hdr_enabled(&config, self.hdr_supported).map_err(error)?;
        let shadow_map_size = self.directional_shadow_size(
            config
                .environment
                .as_ref()
                .and_then(|environment| environment.shadow.as_ref()),
        );
        let accumulation = if hdr {
            post::Accumulation::Rgba16Float
        } else if config.pixel.is_some()
            && config.post.tone_mapping == engine_model::ToneMapping::None
        {
            post::Accumulation::Rgba8UnormSrgb
        } else {
            post::Accumulation::Rgba8Unorm
        };
        if accumulation == post::Accumulation::Rgba8UnormSrgb && !config.post.effects.is_empty() {
            return Err(error(
                "Custom post effects are not available with an rgba8unorm_srgb scene; use hdr auto or tone_mapping aces",
            ));
        }
        if accumulation == post::Accumulation::Rgba8UnormSrgb
            && config.transparency == engine_model::TransparencyMode::Weighted
        {
            return Err(error(
                "Weighted transparency is not available with an rgba8unorm_srgb scene (pixel mode, hdr off, tone_mapping none); use sorted transparency or hdr auto",
            ));
        }
        let scanned_outlines = if presence.outline {
            Some(outline::ScannedSources::scan(entities).map_err(error)?)
        } else {
            None
        };
        let pixel_outlines = config.pixel.as_ref().is_some_and(|p| p.outlines.enabled);
        let outlines = scanned_outlines
            .as_ref()
            .map_or_else(outline::Requirements::default, |scanned| {
                scanned.requirements(pixel_outlines)
            });
        let surface_size = [self.config.width, self.config.height];
        let msaa_samples = self.effective_msaa_samples(config.msaa, accumulation);
        let prepared_query = post::PreparedQuery::new(
            &config,
            surface_size,
            hdr,
            accumulation,
            msaa_samples,
            shadow_map_size,
            outlines,
        );
        let prepared = self
            .render_cache
            .borrow_mut()
            .find_prepared(&prepared_query)
            .ok_or_else(|| {
                error("Render configuration is not prepared; await prepare_scene_render_pipeline before candidate admission")
            })?;
        if let Some(scanned) = &scanned_outlines {
            self.outline_frame.apply_sources(scanned);
        } else {
            self.outline_frame.clear();
        }
        self.outline_pass_count = 0;
        if presence.surface || presence.gpu_particles {
            self.validate_accumulation(entities, accumulation)?;
        }
        // Resolved before any draw state changes, so a missing strip fails cleanly.
        self.grade = match &config.post.lut {
            Some(lut) => {
                let strips = lut::strips(&self.textures, lut).map_err(error)?;
                Some(self.post_passes.tone.lut.grade(&self.device, lut, strips))
            }
            None if config.post.lut_preset != engine_model::LutPreset::None => self
                .post_passes
                .tone
                .lut
                .preset_grade(&self.device, &self.queue, config.post.lut_preset),
            None => None,
        };
        // All consumers are absent from producer views. No target is ever read
        // while attached for writing, and no previous-frame state enters saves.
        // Avoid cloning the entire entity slice when view-texture consumers only
        // hold mesh/primitive presentation; filter them inline in draw_view_staged.
        let has_view_textures = !prepared.views.is_empty() && presence.view_texture;
        // Bind groups retain TextureViews. Drop prior view bindings before replacing
        // targets, including same-name views resized or prepared for another scene.
        if has_view_textures || !self.view_textures.is_empty() {
            self.materials.retain(|key| {
                !key.textures
                    .iter()
                    .any(|t| matches!(t, TextureKey::View(_)))
            });
            self.view_textures.clear();
        }
        if has_view_textures {
            for (view, target) in config.views.iter().zip(&prepared.views) {
                let output = target.output(config.post.fxaa).clone();
                self.view_textures.push((
                    view.id.clone(),
                    GpuTexture {
                        srgb: output.clone(),
                        linear: output,
                        sampler: self.view_texture_sampler.clone(),
                    },
                ));
            }
        }
        let needs_filtered_clone = has_view_textures
            && entities.iter().any(|e| {
                e.view_texture.is_some()
                    && (e.light.is_some()
                        || e.light2d.is_some()
                        || e.decal.is_some()
                        || e.debug_draw.is_some()
                        || e.environment_lighting.is_some()
                        || e.reflection_probe.is_some()
                        || e.gpu_particle_emitter.is_some()
                        || e.instance_set.is_some()
                        || e.instance_burst.is_some()
                        || e.vat_crowd.is_some()
                        || e.surface.is_some()
                        || e.sprite.is_some()
                        || e.tilemap.is_some()
                        || e.sprite_skin.is_some()
                        || (presence.decal
                            && entities.iter().any(|other| {
                                other
                                    .decal
                                    .as_ref()
                                    .is_some_and(|decal| decal.receiver == e.id)
                            })))
            });
        let (source_entities, exclude_view_textures) = if !needs_filtered_clone {
            (std::borrow::Cow::Borrowed(entities), has_view_textures)
        } else {
            (
                std::borrow::Cow::Owned(
                    entities
                        .iter()
                        .filter(|e| e.view_texture.is_none())
                        .cloned()
                        .collect::<Vec<_>>(),
                ),
                false,
            )
        };
        // Authored settings belong to this draw only. Restore host defaults even
        // when a view fails, so later scenes cannot inherit a removed owner.
        let host_environment = (
            self.light_direction,
            self.light_color,
            self.ambient,
            self.fog_color,
            self.clear_color,
            self.exposure,
            self.fog_density,
            self.fog_height_falloff,
            self.fog_base_height,
            self.fog_sun_scatter,
            self.fog_start_distance,
            self.ibl_specular,
            self.hemisphere_ambient,
            self.specular_aa,
            self.contact_shadow,
            self.edge_glow,
            self.sky_settings,
            self.shadows,
        );
        if let Some(environment) = &config.environment {
            self.light_direction =
                Vec3::from_array(environment.light_direction.map(|value| value as f32)).normalize();
            self.light_color = Vec3::from_array(environment.light_color.map(|value| value as f32));
            self.ambient = Vec3::from_array(environment.ambient.map(|value| value as f32));
            self.fog_color = Vec3::from_array(environment.fog_color.map(|value| value as f32));
            self.clear_color = environment.clear_color.map(|value| value as f32);
            self.exposure = environment.exposure as f32;
            self.fog_density = environment.fog_density as f32;
            self.fog_height_falloff = environment.fog.height_falloff;
            self.fog_base_height = environment.fog.base_height;
            self.fog_sun_scatter = environment.fog.sun_scatter;
            self.fog_start_distance = environment.fog.start_distance;
            self.ibl_specular = environment.ibl_specular;
            self.hemisphere_ambient = environment.hemisphere_ambient;
            self.specular_aa = environment.specular_aa;
            self.contact_shadow = environment.contact_shadow;
            self.edge_glow = environment.edge_glow;
            self.sky_settings = environment.sky;
            self.shadows = environment.shadows;
            self.shadow_settings = environment.shadow;
        }
        self.active_view_size = prepared.primary.size;
        self.update_camera();
        let config_rc = {
            let mut cache = self.render_cache.borrow_mut();
            if *cache.presentation_config == *config {
                Rc::clone(&cache.presentation_config)
            } else {
                let rc = config.to_rc();
                cache.presentation_config = Rc::clone(&rc);
                rc
            }
        };
        self.drawing_views = true;
        let primary_camera = self.camera;
        let primary_perspective = primary_camera.perspective;
        let primary_flags = (self.grid, self.gizmos);
        self.active_hdr = prepared.key.hdr;
        self.active_accumulation = prepared.key.accumulation;
        self.post_passes.active_msaa_samples = prepared.key.msaa_samples;
        if prepared.key.msaa_samples == 4 {
            self.ensure_msaa_pipelines(prepared.key.accumulation);
        }
        self.post_pass_count = 0;
        self.material_table_flushed_dirty_this_frame = false;
        self.gpu_profiler.begin_frame(&self.device, &self.queue);
        let mut view_receipt_count = 0usize;
        let mut acquired_frame: Option<wgpu::SurfaceTexture> = None;
        let mut acquired_view: Option<wgpu::TextureView> = None;
        let mut direct_composed = false;
        let surface = [self.config.width, self.config.height];
        let resolved_primary = config
            .pixel
            .is_none()
            .then(|| self.apply_dynamic_resolution(&config, post::resolved(&config, surface)));
        let result: Result<Option<wgpu::CommandEncoder>, RenderError> = (|| {
            // Secondary views share one command encoder with the primary view whenever
            // no shared GPU buffer is overwritten; any shared-buffer write flushes the
            // open encoder first so prior views never alias updated uniforms/instances.
            let mut open_encoder: Option<wgpu::CommandEncoder> = None;
            self.snapping_primary = false;
            let multi_view = !config.views.is_empty();
            for (view_idx, (view, target)) in config.views.iter().zip(&prepared.views).enumerate() {
                self.active_camera_slot = (view_idx + 1) as u8;
                self.camera = Camera::from_view_camera(&view.camera).map_err(error)?;
                self.active_view_size = target.size;
                self.grid = false;
                self.gizmos = false;
                self.update_camera();
                let before = self.post_pass_count;
                let view_debug = matches!(source_entities, std::borrow::Cow::Borrowed(_))
                    .then_some(&frame_debug);
                self.draw_view(
                    view_pass::ViewDrawRequest {
                        entities: &source_entities,
                        particle_instances: particles,
                        trail_strips: trails,
                        target,
                        settings: &config.post,
                        exclude_view_textures,
                        pre_debug: view_debug,
                        presence,
                        multi_view,
                        preserve_for_next_view: true,
                        use_retained,
                    },
                    &mut open_encoder,
                )?;
                if let Some(slot) = self.view_receipts.get_mut(view_receipt_count) {
                    if slot.id != view.id {
                        slot.id.clear();
                        slot.id.push_str(&view.id);
                    }
                    slot.size = view.size;
                    slot.instances = self.mesh_instance_count;
                    slot.mesh_batches = self.mesh_batch_count;
                    slot.lod_culled = self.lod_culled;
                    slot.sprite_visibility = self.sprite_visibility;
                    slot.gpu_particles.clear();
                    slot.gpu_particles
                        .extend(self.gpu_particle_receipts.iter().cloned());
                    slot.sprite_batches = self.sprite_batch_count;
                    slot.post_passes = self.post_pass_count - before;
                } else {
                    self.view_receipts.push(ViewReceipt {
                        id: view.id.clone(),
                        size: view.size,
                        instances: self.mesh_instance_count,
                        mesh_batches: self.mesh_batch_count,
                        lod_culled: self.lod_culled,
                        sprite_visibility: self.sprite_visibility,
                        gpu_particles: self.gpu_particle_receipts.clone(),
                        sprite_batches: self.sprite_batch_count,
                        post_passes: self.post_pass_count - before,
                    });
                }
                view_receipt_count += 1;
            }
            self.view_receipts.truncate(view_receipt_count);
            if has_view_textures {
                self.flush_open_encoder(&mut open_encoder);
            }
            self.active_camera_slot = 0;
            self.snapping_primary = true;
            self.camera = primary_camera;
            self.grid = primary_flags.0;
            self.gizmos = primary_flags.1;
            self.active_view_size = prepared.primary.size;
            if let Some(pixel) = &config.pixel
                && !self.camera.perspective
            {
                // The projection spans the overscanned target in internal pixels of
                // `pixel_world_size`; the visible image is its centre.
                self.camera.ortho_height =
                    (prepared.primary.size[1] as f64 * pixel.pixel_world_size) as f32;
            }
            self.update_camera();
            // Only the primary target carries overscan; the dither pattern is anchored
            // to the visible internal image, and every other target is its own image.
            if let Some(grade) = &mut self.grade {
                grade.overscan = config.pixel.as_ref().map_or_else(
                    || config.resolution.as_ref().map_or(0, |r| r.overscan),
                    |pixel| pixel.overscan,
                );
            }
            // Pixel snap applies to the orthographic primary view only; the other
            // views draw the simulation's positions.
            let snap_view = self.snap_view(config.pixel.as_ref());
            let (primary_entities, snap) = if presence.pixel_snap {
                stability::snap_entities(entities, snap_view.as_ref())
            } else {
                (
                    std::borrow::Cow::Borrowed(entities),
                    stability::SnapReceipt::default(),
                )
            };
            self.snap_receipt = snap;
            let (primary_entities, sprites) = if presence.pixel_sprite {
                self.with_pixel_sprites(
                    primary_entities,
                    snap_view.as_ref(),
                    config.pixel.as_ref().map_or(0., |p| p.pixel_world_size),
                )
            } else {
                (primary_entities, pixel_sprites::Receipt::default())
            };
            self.pixel_sprite_receipt = sprites;
            let primary_debug = (matches!(primary_entities, std::borrow::Cow::Borrowed(_))
                || (frame_debug.depth.is_empty() && frame_debug.overlay.is_empty()))
            .then_some(&frame_debug);
            // Single-view 1:1 non-pixel frames with no post-tone editor/debug lines render
            // the final post pass (Tone/LUT or FXAA) directly into the swapchain/offscreen
            // target, eliminating the redundant full-resolution Compose blit pass.
            let direct_swapchain_eligible = config.views.is_empty()
                && config.pixel.is_none()
                && self.selected.is_empty()
                && !presence.debug_draw
                && self.primary_compensation() == [0., 0.]
                && resolved_primary.is_some_and(|r| {
                    r.viewport == [0, 0, surface[0], surface[1]]
                        && r.internal == surface
                        && r.target == surface
                        && r.overscan == 0
                });
            if direct_swapchain_eligible {
                match self.acquire_output_target()? {
                    AcquiredOutput::Ready { frame, view } => {
                        self.post_passes.tone.set_direct_output(Some(view.clone()));
                        acquired_frame = frame;
                        acquired_view = Some(view);
                    }
                    AcquiredOutput::SkipFrame => {
                        return Ok(None);
                    }
                }
            }
            let draw_result = self.draw_view(
                view_pass::ViewDrawRequest {
                    entities: &primary_entities,
                    particle_instances: particles,
                    trail_strips: trails,
                    target: &prepared.primary,
                    settings: &config.post,
                    exclude_view_textures: false,
                    pre_debug: primary_debug,
                    presence,
                    multi_view,
                    preserve_for_next_view: false,
                    use_retained,
                },
                &mut open_encoder,
            );
            direct_composed = self.post_passes.tone.take_direct_output_used();
            draw_result?;
            Ok(Some(
                open_encoder.expect("primary view returns open command encoder"),
            ))
        })();
        (
            self.light_direction,
            self.light_color,
            self.ambient,
            self.fog_color,
            self.clear_color,
            self.exposure,
            self.fog_density,
            self.fog_height_falloff,
            self.fog_base_height,
            self.fog_sun_scatter,
            self.fog_start_distance,
            self.ibl_specular,
            self.hemisphere_ambient,
            self.specular_aa,
            self.contact_shadow,
            self.edge_glow,
            self.sky_settings,
            self.shadows,
        ) = host_environment;
        self.shadow_settings = None;
        self.drawing_views = false;
        self.active_camera_slot = 0;
        self.snapping_primary = true;
        self.camera = primary_camera;
        self.grid = primary_flags.0;
        self.gizmos = primary_flags.1;
        self.active_view_size = prepared.primary.size;
        self.update_camera();
        // Do not let per-draw material groups pin outputs after the target cache
        // retires a failed/superseded candidate. GPU submissions retain their own
        // references; the cache alone owns persistent target allocations.
        if !self.view_textures.is_empty() {
            self.materials.retain(|key| {
                !key.textures
                    .iter()
                    .any(|t| matches!(t, TextureKey::View(_)))
            });
            self.view_textures.clear();
        }
        self.grade = None;
        let mut encoder = match result {
            Ok(Some(encoder)) => encoder,
            Ok(None) => {
                self.gpu_profiler.abort_frame();
                return Ok(());
            }
            Err(err) => {
                self.gpu_profiler.abort_frame();
                return Err(err);
            }
        };
        let (frame, view) = match acquired_view {
            Some(view) => (acquired_frame, view),
            None => match self.acquire_output_target() {
                Ok(AcquiredOutput::Ready { frame, view }) => (frame, view),
                Ok(AcquiredOutput::SkipFrame) => {
                    self.gpu_profiler.abort_frame();
                    return Ok(());
                }
                Err(err) => {
                    self.gpu_profiler.abort_frame();
                    return Err(err);
                }
            },
        };
        if direct_composed {
            self.direct_swapchain_composed = true;
        } else if let Some(pixel) = &config.pixel {
            self.direct_swapchain_composed = false;
            let linear_view = frame
                .as_ref()
                .and_then(|frame| self.post_passes.compose.linear_view(&frame.texture));
            self.post_passes.compose.draw_pixel(
                &self.queue,
                &mut encoder,
                &prepared.compose,
                &config,
                &compose::PixelDraw {
                    settings: pixel,
                    fit: &pixel::fit(surface, pixel),
                    primary: &prepared.primary.tone,
                    over: linear_view.as_ref().unwrap_or(&view),
                    compensation: self.primary_compensation(),
                },
                compose::PixelOutput {
                    view: &view,
                    size: surface,
                },
                Some(&mut self.gpu_profiler),
            );
        } else {
            self.direct_swapchain_composed = false;
            let resolved_primary = resolved_primary.unwrap_or_else(|| {
                self.apply_dynamic_resolution(&config, post::resolved(&config, surface))
            });
            self.post_passes.compose.draw(
                &self.queue,
                &mut encoder,
                &prepared.compose,
                &config,
                compose::ComposeTarget {
                    output: &view,
                    size: surface,
                    compensation: self.primary_compensation(),
                    resolved: resolved_primary,
                },
                Some(&mut self.gpu_profiler),
            );
        }
        if let Err(err) = self
            .ui_views
            .draw(self, &mut encoder, &view, &prepared, &config)
        {
            self.gpu_profiler.abort_frame();
            return Err(err);
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.ui_overlay.draw(&mut encoder, &view);
        self.gpu_profiler.resolve_and_copy(&mut encoder);
        if self.bindless_textures.is_enabled() {
            if self.material_table.has_dirty() {
                self.material_table.flush(&self.queue);
            } else if !self.material_table_flushed_dirty_this_frame
                && !self.material_table.is_empty()
            {
                self.material_table.note_unchanged_frame();
            }
        }
        self.material_table_flushed_dirty_this_frame = false;
        self.queue.submit([encoder.finish()]);
        self.gpu_profiler.finish_frame_after_submit();
        #[cfg(test)]
        {
            self.queue_submits += 1;
        }
        if let Some(frame) = frame {
            self.queue.present(frame);
        }
        self.pixel_ortho = !primary_perspective;
        {
            let mut cache = self.render_cache.borrow_mut();
            if cache.active_key != prepared.key {
                cache.active_key = prepared.key.clone();
            }
            if *cache.active_config != *config_rc {
                cache.active_config = config_rc;
            }
        }
        self.finish_gpu_particles();
        if presence.terrain {
            let prev_len = self.terrain_meshes.len();
            self.terrain_active = prepared_terrain_keys;
            self.terrain_meshes
                .retain(|key, _| self.terrain_active.contains(key));
            if self.terrain_meshes.len() != prev_len {
                self.geometry_generation = self.geometry_generation.wrapping_add(1);
            }
        } else if !self.terrain_active.is_empty() || !self.terrain_meshes.is_empty() {
            self.terrain_active.clear();
            if !self.terrain_meshes.is_empty() {
                self.terrain_meshes.clear();
                self.geometry_generation = self.geometry_generation.wrapping_add(1);
            }
        }
        self.frame_count = self.frame_count.wrapping_add(1);
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.offscreen_ready = self.offscreen_output.is_some();
        }
        Ok(())
    }

    /// Synchronously flush pending GPU timestamp readbacks (for offscreen benchmarks
    /// and tests; never call in interactive render loops).
    pub fn flush_gpu_profiler_blocking(&mut self) {
        self.gpu_profiler
            .flush_readback_blocking(&self.device, &self.queue);
    }

    /// Native offscreen renderer supporting high-resolution benchmark targets
    /// (e.g. 1920x1080, 2560x1440, 3840x2160) up to 4096x4096 while preserving
    /// `create_native_offscreen`'s bounded 2048px capture contract.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn create_native_offscreen_unbounded(size: [u32; 2]) -> Result<Self, RenderError> {
        if size[0] == 0 || size[1] == 0 || size[0] > 4096 || size[1] > 4096 {
            return Err(error(
                "Unbounded offscreen benchmark dimensions require 1..=4096 per side",
            ));
        }
        let init_size = [
            size[0].min(capture::MAX_CAPTURE_SIDE),
            size[1].min(capture::MAX_CAPTURE_SIDE),
        ];
        let mut renderer = Self::create_native_offscreen(init_size).await?;
        if init_size != size {
            renderer.resize_offscreen_unbounded(size[0], size[1])?;
        }
        Ok(renderer)
    }

    /// Resize a native offscreen renderer up to adapter limits (including 1440p and 4K)
    /// for offscreen benchmarking.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn resize_offscreen_unbounded(
        &mut self,
        width: u32,
        height: u32,
    ) -> Result<(), RenderError> {
        if width == 0 || height == 0 {
            return Ok(());
        }
        if width > self.max_dimension || height > self.max_dimension {
            return Err(error(format!(
                "Offscreen benchmark target exceeds adapter limit {}",
                self.max_dimension
            )));
        }
        if self.config.width != width || self.config.height != height {
            let surface = [width, height];
            let mut cache = self.render_cache.borrow_mut();
            let mut prepared = Vec::new();
            for previous in &cache.prepared {
                let resized_key = previous.key.resized(surface);
                if post::validate_allocation(&resized_key, self.max_dimension).is_ok() {
                    prepared.push(Rc::new(
                        post::prepare(
                            &self.device,
                            &self.post_passes,
                            resized_key,
                            self.max_dimension,
                        )
                        .map_err(error)?,
                    ));
                }
            }
            for candidate in &prepared {
                cache.note_allocation(candidate.bytes);
            }
            cache.prepared = prepared;
            cache.active_key = cache.active_key.resized(surface);
            cache.manual_key = cache.manual_key.resized(surface);
            cache.generation = cache.generation.wrapping_add(1);
            drop(cache);
            self.config.width = width;
            self.config.height = height;
            self.surface_generation = self.surface_generation.wrapping_add(1);
            self.opaque_bundles.invalidate();
            self.active_view_size = self.primary_resolution().internal;
            if self.offscreen_output.is_some() {
                self.offscreen_output = Some(capture::target(&self.device, [width, height]));
                self.offscreen_ready = false;
            }
            self.update_camera();
        }
        Ok(())
    }

    /// Read back the current offscreen display texture at any benchmark resolution
    /// (1080p, 1440p, 4K) and return `(pixel_sha256, non_blank)` where `non_blank`
    /// verifies that rendered pixels are not a uniform blank clear color.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn capture_offscreen_checksum_unbounded(&mut self) -> Result<(String, bool), RenderError> {
        if let Some(message) = self.lost_message() {
            return Err(error(message));
        }
        let view = self.offscreen_output.as_ref().ok_or_else(|| {
            error("capture_offscreen_checksum_unbounded requires offscreen output")
        })?;
        if !self.offscreen_ready {
            return Err(error("Draw an admitted scene before capturing checksum"));
        }
        let size = [self.config.width, self.config.height];
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let row_bytes = size[0] * 4;
        let padded_row = row_bytes.div_ceil(align) * align;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Benchmark offscreen RGBA readback"),
            size: u64::from(padded_row) * u64::from(size[1]),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Benchmark offscreen readback copy"),
            });
        encoder.copy_texture_to_buffer(
            view.texture().as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(size[1]),
                },
            },
            wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
        );
        let submission = self.queue.submit([encoder.finish()]);
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(std::time::Duration::from_secs(10)),
            })
            .map_err(error)?;
        receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .map_err(error)?
            .map_err(error)?;
        let mapped = buffer.slice(..).get_mapped_range().map_err(error)?;
        let mut hasher = sha2::Sha256::new();
        let row_len = row_bytes as usize;
        let stride = padded_row as usize;
        let mut first_pixel: Option<[u8; 4]> = None;
        let mut non_blank = false;
        for row in mapped.chunks_exact(stride).take(size[1] as usize) {
            let line = &row[..row_len];
            use sha2::Digest as _;
            hasher.update(line);
            if !non_blank {
                for &cur in line.as_chunks::<4>().0 {
                    match first_pixel {
                        None => first_pixel = Some(cur),
                        Some(first) if cur != first => {
                            non_blank = true;
                            break;
                        }
                        _ => {}
                    }
                }
            }
        }
        drop(mapped);
        buffer.unmap();
        if let Some(failure) = self.gpu_failure() {
            return Err(error(failure));
        }
        self.gpu_profiler.poll_readback(&self.device, &self.queue);
        use sha2::Digest as _;
        Ok((format!("{:x}", hasher.finalize()), non_blank))
    }
}
