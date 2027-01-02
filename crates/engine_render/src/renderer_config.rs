//! Scene pipeline selection, sprite batch registration, and render-pipeline staging.
use super::*;

impl SceneRenderer {
    pub(super) fn scene_pipelines(&self) -> &ScenePipelines {
        match self.active_accumulation {
            post::Accumulation::Rgba16Float => self.scene_hdr.as_ref().unwrap_or(&self.scene_ldr),
            post::Accumulation::Rgba8UnormSrgb => self
                .scene_srgb
                .as_ref()
                .expect("sRGB scene pipelines are compiled when the configuration is admitted"),
            post::Accumulation::Rgba8Unorm => &self.scene_ldr,
        }
    }
    pub(super) fn msaa_scene_pipelines(&self) -> &pipelines::MsaaScenePipelines {
        match self.active_accumulation {
            post::Accumulation::Rgba16Float => self
                .post_passes
                .msaa_hdr
                .as_deref()
                .or(self.post_passes.msaa_ldr.as_deref())
                .expect("MSAA 4x scene pipelines are compiled when msaa 4 is admitted"),
            post::Accumulation::Rgba8Unorm => self
                .post_passes
                .msaa_ldr
                .as_deref()
                .expect("MSAA 4x scene pipelines are compiled when msaa 4 is admitted"),
            post::Accumulation::Rgba8UnormSrgb => {
                unreachable!("pixel mode requires msaa 1")
            }
        }
    }
    /// Whether this adapter/backend supports 4x hardware MSAA + resolve for `accumulation`.
    pub(super) fn msaa_x4_supported(&self, accumulation: post::Accumulation) -> bool {
        if accumulation == post::Accumulation::Rgba8UnormSrgb {
            return false;
        }
        #[cfg(test)]
        if let Some(forced) = self.post_passes.msaa_x4_override {
            return forced;
        }
        if self.backend_name == "Gl" || self.backend_name == "Noop" {
            return false;
        }
        self.capabilities
            .get("device_limits_profile")
            .and_then(serde_json::Value::as_str)
            == Some("webgpu_native")
    }
    pub(super) fn effective_msaa_samples(
        &self,
        requested: u32,
        accumulation: post::Accumulation,
    ) -> u32 {
        post::effective_msaa_samples(requested, self.msaa_x4_supported(accumulation))
    }
    /// Lazily compile 4x MSAA scene, sky, custom-program, and GPU-particle pipelines on demand.
    /// Scenes with default `msaa == 1` never invoke this and pay zero startup or per-frame cost.
    pub(super) fn ensure_msaa_pipelines(&mut self, accumulation: post::Accumulation) -> u32 {
        if accumulation == post::Accumulation::Rgba8UnormSrgb {
            return 0;
        }
        let mut compiled = 0u32;
        let use_hdr = accumulation == post::Accumulation::Rgba16Float && self.scene_hdr.is_some();
        let need_scene = if use_hdr {
            self.post_passes.msaa_hdr.is_none()
        } else {
            self.post_passes.msaa_ldr.is_none()
        };
        if need_scene {
            let format = if use_hdr {
                wgpu::TextureFormat::Rgba16Float
            } else {
                wgpu::TextureFormat::Rgba8Unorm
            };
            let built = Box::new(pipelines::build_msaa_scene_pipelines(
                &pipelines::MsaaScenePipelineInputs {
                    device: &self.device,
                    camera_layout: &self.camera_layout,
                    shadow_layout: &self.shadow_layout,
                    material_layout: &self.material_layout,
                    skin_layout: &self.skin_layout,
                    texture_layout: &self.texture_layout,
                    soft_layout: &self.soft_layout,
                    pipeline_cache: self.pipeline_cache.as_ref(),
                },
                &mut self.shader_cache,
                format,
                4,
            ));
            if use_hdr {
                self.post_passes.msaa_hdr = Some(built);
            } else {
                self.post_passes.msaa_ldr = Some(built);
            }
            compiled += pipelines::MsaaScenePipelines::PIPELINES;
        }
        compiled += self.sky_pass.ensure_msaa(&self.device, accumulation);
        if !self.programs.borrow().programs.is_empty() {
            let layouts = program_gpu::Layouts {
                camera: &self.camera_layout,
                shadows: &self.shadow_layout,
                material: &self.material_layout,
                skin: &self.skin_layout,
                texture: &self.texture_layout,
                post: &self.post_passes.effects,
                soft: &self.soft_layout,
                cache: self.pipeline_cache.as_ref(),
            };
            let device = &self.device;
            let shader_cache = &mut self.shader_cache;
            let mut cache = self.programs.borrow_mut();
            cache.programs.retain(|_, program| {
                compiled += program.ensure_msaa(device, shader_cache, &layouts, use_hdr);
                true
            });
        }
        compiled += self.ensure_gpu_particles_msaa(use_hdr);
        self.pipeline_prepares += compiled;
        compiled
    }
    pub fn set_burst_scale(&mut self, scale: f32) -> Result<(), RenderError> {
        if !scale.is_finite() || !(0. ..=1.).contains(&scale) {
            return Err(error("Burst quality scale must be within 0..1"));
        }
        self.burst_scale = scale;
        Ok(())
    }
    pub fn set_presentation_tick(&mut self, tick: u64, fraction: f32) -> Result<(), RenderError> {
        let (tick, fraction) = presentation_clock::normalize(tick, fraction).map_err(error)?;
        self.presentation_tick = tick;
        self.presentation_fraction = fraction;
        Ok(())
    }
    /// Compile the `Rgba8UnormSrgb` scene and outline pipelines once; returns how many it compiled.
    pub(super) fn ensure_srgb_pipelines(&mut self) -> u32 {
        if self.scene_srgb.is_some() {
            return 0;
        }
        self.scene_srgb = Some(
            self.scene_builder
                .build(wgpu::TextureFormat::Rgba8UnormSrgb),
        );
        let compiled = SceneBuilder::PIPELINES
            + self
                .post_passes
                .outline
                .ensure_srgb(&self.device, self.pipeline_cache.as_ref());
        self.pipeline_prepares += compiled;
        compiled
    }
    /// Compile the weighted-transparency pipelines once; returns how many it compiled.
    /// Their mesh shaders are among the slowest to compile on WebGL2, and most games
    /// never select this mode.
    pub(super) fn ensure_oit_pipelines(&mut self) -> u32 {
        if self.oit.is_some() || !self.hdr_supported {
            return 0;
        }
        self.oit = Some(self.scene_builder.build_oit(&self.post_passes.oit_layout));
        self.pipeline_prepares += oit::Pipelines::PIPELINES;
        oit::Pipelines::PIPELINES
    }
    pub fn set_presentation_time(&mut self, seconds: f32) -> Result<(), RenderError> {
        if !seconds.is_finite() || !(0. ..=1_000_000.).contains(&seconds) {
            return Err(error(
                "Presentation time must be finite within 0..1000000 seconds",
            ));
        }
        self.presentation_time = seconds;
        Ok(())
    }
    /// Replace game-owned 2D sprite batches drawn alongside scene sprites and tilemaps.
    /// Batches live outside the 4,096-entity cap and share the 65,536-quad 2D budget.
    pub fn set_sprite_batches(
        &mut self,
        batches: engine_model::SpriteBatches2d,
    ) -> Result<(), RenderError> {
        batches.validate().map_err(error)?;
        self.sprite_batches = Arc::new(batches);
        self.sprite_batches_revision = self.sprite_batches_revision.wrapping_add(1);
        Ok(())
    }
    /// Install shared game-owned 2D sprite batches without cloning the instance vectors.
    /// Skips re-validation when the exact `Arc` is already staged.
    pub fn set_sprite_batches_shared(
        &mut self,
        batches: Arc<engine_model::SpriteBatches2d>,
    ) -> Result<(), RenderError> {
        if Arc::ptr_eq(&self.sprite_batches, &batches) {
            return Ok(());
        }
        batches.validate().map_err(error)?;
        self.sprite_batches = batches;
        self.sprite_batches_revision = self.sprite_batches_revision.wrapping_add(1);
        Ok(())
    }
    /// Interpolate and install two game-owned 2D sprite batch snapshots at `alpha` in `[0, 1]`,
    /// reusing the renderer's pooled `Arc<SpriteBatches2d>` capacity in place.
    pub fn set_interpolated_sprite_batches(
        &mut self,
        previous: &engine_model::SpriteBatches2d,
        current: &engine_model::SpriteBatches2d,
        alpha: f32,
    ) -> Result<(), RenderError> {
        previous.validate().map_err(error)?;
        current.validate().map_err(error)?;
        self.sprite_batches = Arc::clone(&self.empty_sprite_batches);
        let target = Arc::make_mut(&mut self.interpolated_sprite_batches);
        engine_model::interpolate_sprite_batches_validated_into(previous, current, alpha, target)
            .map_err(error)?;
        self.sprite_batches = Arc::clone(&self.interpolated_sprite_batches);
        self.sprite_batches_revision = self.sprite_batches_revision.wrapping_add(1);
        Ok(())
    }
    /// Zero-alloc pooled interpolation for shared `PoseFrame` sprite batch brackets:
    /// validates each `(previous, current)` `Arc` pair at most once and writes interpolated
    /// instances directly into the renderer's reusable `Arc<SpriteBatches2d>` buffer.
    pub fn set_interpolated_sprite_batches_shared(
        &mut self,
        previous: Arc<engine_model::SpriteBatches2d>,
        current: Arc<engine_model::SpriteBatches2d>,
        alpha: f32,
    ) -> Result<(), RenderError> {
        let pair_cached = self
            .validated_sprite_batch_pair
            .as_ref()
            .is_some_and(|(prev, curr)| {
                Arc::ptr_eq(prev, &previous) && Arc::ptr_eq(curr, &current)
            });
        if !pair_cached {
            let prev_already_valid = self
                .validated_sprite_batch_pair
                .as_ref()
                .is_some_and(|(_, curr)| Arc::ptr_eq(curr, &previous));
            if !prev_already_valid {
                previous.validate().map_err(error)?;
            }
            current.validate().map_err(error)?;
            self.validated_sprite_batch_pair = Some((Arc::clone(&previous), Arc::clone(&current)));
        }
        // Release the staged Arc first so `Arc::make_mut` reuses `interpolated_sprite_batches`
        // exclusively with zero cloning and zero heap allocations across 144+ Hz sub-frames.
        self.sprite_batches = Arc::clone(&self.empty_sprite_batches);
        let target = Arc::make_mut(&mut self.interpolated_sprite_batches);
        engine_model::interpolate_sprite_batches_validated_into(&previous, &current, alpha, target)
            .map_err(error)?;
        self.sprite_batches = Arc::clone(&self.interpolated_sprite_batches);
        self.sprite_batches_revision = self.sprite_batches_revision.wrapping_add(1);
        Ok(())
    }
    /// Clear any staged game-owned 2D sprite batches from subsequent draws.
    pub fn clear_sprite_batches(&mut self) {
        self.validated_sprite_batch_pair = None;
        if !self.sprite_batches.batches.is_empty() {
            self.sprite_batches = Arc::clone(&self.empty_sprite_batches);
            self.sprite_batches_revision = self.sprite_batches_revision.wrapping_add(1);
        }
    }
    /// Read the currently staged game-owned 2D sprite batches.
    pub fn sprite_batches(&self) -> &engine_model::SpriteBatches2d {
        &self.sprite_batches
    }
    pub(super) fn fill_post_materials(
        &self,
        settings: &engine_model::PostProcessSettings,
        out: &mut Vec<MaterialKey>,
    ) -> Result<(), RenderError> {
        out.clear();
        for effect in &settings.effects {
            out.push(self.attach_program(
                MaterialKey::new(
                    [TextureKey::White; 5],
                    material::Values::default().parameters(false),
                ),
                Some(effect),
                engine_assets::ProgramDomain::Post,
            )?);
        }
        Ok(())
    }
    pub(super) fn validate_post_materials(
        &self,
        settings: &engine_model::PostProcessSettings,
    ) -> Result<(), RenderError> {
        for effect in &settings.effects {
            self.validate_program(effect, engine_assets::ProgramDomain::Post)?;
        }
        Ok(())
    }
    pub(super) fn selected_render_config<'a>(
        &self,
        entities: &'a [RenderEntity],
    ) -> Result<post::SelectedConfig<'a>, RenderError> {
        let presence = EntityPresence::scan(entities);
        self.selected_render_config_with_presence(entities, presence)
    }
    pub(super) fn selected_render_config_with_presence<'a>(
        &self,
        entities: &'a [RenderEntity],
        presence: EntityPresence,
    ) -> Result<post::SelectedConfig<'a>, RenderError> {
        if !presence.render_pipeline && !presence.view_texture {
            let config = Rc::clone(&self.render_cache.borrow().manual);
            if *self.render_cache.borrow().active_config != *config {
                config.validate().map_err(error)?;
            }
            self.validate_post_materials(&config.post)?;
            return Ok(post::SelectedConfig::Shared(config));
        }
        let selected = if presence.render_pipeline {
            let mut found = None;
            for entity in entities {
                if !entity.active {
                    continue;
                }
                if let Some(pipeline) = entity.render_pipeline.as_deref() {
                    if found.is_some() {
                        return Err(error("At most one active render pipeline is allowed"));
                    }
                    found = Some(pipeline);
                    if presence.render_pipeline_count == 1 {
                        break;
                    }
                }
            }
            found
        } else {
            None
        };
        let config = match selected {
            Some(pipeline) => post::SelectedConfig::Borrowed(pipeline),
            None => post::SelectedConfig::Shared(Rc::clone(&self.render_cache.borrow().manual)),
        };
        // Targets are shared by every configuration with the same allocation, so
        // the live fields of the selected one are validated here, every time it
        // differs from the last validated active config (NaN != NaN forces validation).
        if *self.render_cache.borrow().active_config != *config {
            config.validate().map_err(error)?;
        }
        self.validate_post_materials(&config.post)?;
        let need_dormant_or_view_texture_scan = presence.view_texture
            || usize::try_from(presence.render_pipeline_count).unwrap_or(usize::MAX)
                > usize::from(selected.is_some());
        if need_dormant_or_view_texture_scan {
            for entity in entities {
                // Dormant pipelines can become active without an asset-load boundary.
                if let Some(pipeline) = entity.render_pipeline.as_deref()
                    && !selected.is_some_and(|s| std::ptr::eq(s, pipeline))
                {
                    pipeline.validate().map_err(error)?;
                    self.validate_post_materials(&pipeline.post)?;
                }
                if let Some(binding) = &entity.view_texture {
                    binding.validate().map_err(error)?;
                    if !config.views.iter().any(|view| view.id == binding.view) {
                        return Err(error(format!(
                            "Unknown view texture source {}",
                            binding.view
                        )));
                    }
                    if entity.terrain.is_some()
                        || entity.sprite.is_some()
                        || entity.tilemap.is_some()
                        || entity.sprite_skin.is_some()
                        || (entity.mesh_id.is_none()
                            && entity.procedural_mesh.is_none()
                            && !["box", "sphere", "capsule", "cylinder", "ring"]
                                .contains(&entity.kind.as_str()))
                    {
                        return Err(error(
                            "View textures require mesh, procedural mesh or primitive geometry",
                        ));
                    }
                    if entity.color_texture.is_some() {
                        return Err(error("View texture conflicts with authored color texture"));
                    }
                }
            }
        }
        Ok(config)
    }
    /// The allocation `config` needs at the current surface size.
    pub(super) fn allocation_key(
        &self,
        config: &engine_model::RenderPipeline,
    ) -> Result<post::AllocationKey, String> {
        let mut key = post::AllocationKey::new(
            config,
            [self.config.width, self.config.height],
            post::hdr_enabled(config, self.hdr_supported)?,
            self.directional_shadow_size(
                config
                    .environment
                    .as_ref()
                    .and_then(|environment| environment.shadow.as_ref()),
            ),
        );
        key.msaa_samples = self.effective_msaa_samples(config.msaa, key.accumulation);
        // Custom post targets are linear8/float; do not silently lose palette
        // precision when combining that path with the explicit sRGB scene.
        if key.accumulation == post::Accumulation::Rgba8UnormSrgb && key.custom_effects {
            return Err("Custom post effects are not available with an rgba8unorm_srgb scene; use hdr auto or tone_mapping aces".into());
        }
        // The weighted-transparency resolve is compiled for the other scene formats only.
        if key.accumulation == post::Accumulation::Rgba8UnormSrgb
            && config.transparency == engine_model::TransparencyMode::Weighted
        {
            return Err("Weighted transparency is not available with an rgba8unorm_srgb scene (pixel mode, hdr off, tone_mapping none); use sorted transparency or hdr auto".into());
        }
        Ok(key)
    }
    /// Entities whose pipelines are compiled for the other scene formats only cannot draw
    /// into the sRGB accumulation; refuse them at admission with the reason.
    pub(super) fn validate_accumulation(
        &self,
        entities: &[RenderEntity],
        accumulation: post::Accumulation,
    ) -> Result<(), RenderError> {
        if accumulation != post::Accumulation::Rgba8UnormSrgb {
            return Ok(());
        }
        for entity in entities.iter().filter(|entity| entity.active) {
            if entity.surface.is_some() {
                return Err(unsupported_srgb_accumulation_error(
                    "Authored material programs (engine.surface@1)",
                ));
            }
            if entity.gpu_particle_emitter.is_some() {
                return Err(unsupported_srgb_accumulation_error("GPU particles"));
            }
        }
        Ok(())
    }
    /// Every LUT texture the grade can read is loaded and exactly `size² × size` pixels.
    pub(super) fn validate_grade(
        &self,
        config: &engine_model::RenderPipeline,
    ) -> Result<(), RenderError> {
        match &config.post.lut {
            Some(lut) => lut::strips(&self.textures, lut).map(drop).map_err(error),
            None => Ok(()),
        }
    }
    /// The LUT textures every render pipeline in `entities`, and the host-selected one,
    /// declares, whether or not its blend uses them yet.
    pub(super) fn lut_textures(&self, entities: &[RenderEntity]) -> BTreeSet<String> {
        let cache = self.render_cache.borrow();
        entities
            .iter()
            .filter_map(|entity| entity.render_pipeline.as_deref())
            .chain(std::iter::once(cache.manual.as_ref()))
            .filter_map(|pipeline| pipeline.post.lut.as_ref())
            .flat_map(|lut| lut.texture_ids().map(str::to_owned))
            .collect()
    }
    pub(super) fn scene_allocation_key(
        &self,
        config: &engine_model::RenderPipeline,
        entities: &[RenderEntity],
    ) -> Result<post::AllocationKey, String> {
        let mut key = self.allocation_key(config)?;
        let outlines = outline::requirements(
            entities,
            config
                .pixel
                .as_ref()
                .is_some_and(|pixel| pixel.outlines.enabled),
        )?;
        key.outline_targets = outlines.targets;
        key.outline_normals = outlines.normals;
        Ok(key)
    }
    pub(super) fn allocation_ready(&self, config: &engine_model::RenderPipeline) -> bool {
        if self.validate_post_materials(&config.post).is_err() {
            return false;
        }
        self.allocation_key(config).is_ok_and(|key| {
            self.render_cache
                .borrow()
                .prepared
                .iter()
                .any(|prepared| prepared.key == key)
        })
    }
    pub fn render_pipeline_ready(&self, entities: &[RenderEntity]) -> bool {
        if !self.gpu_particles_ready(entities)
            || procedural::sources(entities).is_err()
            || debug::extract(entities).is_err()
            || lighting2d::extract_if_active(entities).is_err()
            || sprites::validate(entities).is_err()
        {
            return false;
        }
        self.selected_render_config(entities).is_ok_and(|config| {
            if self.validate_post_materials(&config.post).is_err() {
                return false;
            }
            self.scene_allocation_key(&config, entities)
                .is_ok_and(|key| {
                    self.render_cache
                        .borrow()
                        .prepared
                        .iter()
                        .any(|p| p.key == key)
                })
        })
    }
    pub fn prepare_scene_render_pipeline(
        &mut self,
        entities: &[RenderEntity],
    ) -> Result<Admission, RenderError> {
        // Reject malformed raw presentation before touching the prepared target cache.
        gpu_particles::validate(entities, self.gpu_particles_supported).map_err(error)?;
        self.validate_gpu_particle_textures(entities)?;
        procedural::sources(entities).map_err(error)?;
        debug::extract(entities).map_err(error)?;
        lighting2d::extract_if_active(entities).map_err(error)?;
        sprites::validate(entities).map_err(error)?;
        terrain::sources(entities, &mut self.terrain_hashes).map_err(error)?;
        self.validate_environment(entities)?;
        let config = self.selected_render_config(entities)?;
        let accumulation = self.allocation_key(&config).map_err(error)?.accumulation;
        self.validate_accumulation(entities, accumulation)?;
        self.validate_grade(&config)?;
        let outlines = outline::requirements(
            entities,
            config
                .pixel
                .as_ref()
                .is_some_and(|pixel| pixel.outlines.enabled),
        )
        .map_err(error)?;
        let targets = self.stage_render_pipeline_targets(config.into_owned(), false, outlines)?;
        self.stage_gpu_particles(entities, targets)
    }
    pub fn configure_render_pipeline(&mut self, json: &str) -> Result<Admission, RenderError> {
        if json.len() > 64 * 1024 {
            return Err(error("Render configuration exceeds 64 KiB"));
        }
        let config =
            engine_model::RenderPipeline::parse_value(serde_json::from_str(json).map_err(error)?)
                .map_err(error)?;
        self.validate_grade(&config)?;
        self.stage_render_pipeline(config, true)
    }
    /// Prepare speculative targets without selecting the manual or active view.
    pub fn prepare_render_pipeline_hint(&mut self, json: &str) -> Result<Admission, RenderError> {
        if json.len() > 64 * 1024 {
            return Err(error("Render configuration exceeds 64 KiB"));
        }
        let config =
            engine_model::RenderPipeline::parse_value(serde_json::from_str(json).map_err(error)?)
                .map_err(error)?;
        self.stage_render_pipeline(config, false)
    }
    pub fn discard_render_pipeline_hints(&mut self) {
        let mut cache = self.render_cache.borrow_mut();
        cache.generation = cache.generation.wrapping_add(1);
        let (manual, active) = (cache.manual_key.clone(), cache.active_key.clone());
        cache
            .prepared
            .retain(|entry| entry.key == active || entry.key == manual);
    }
    pub fn render_pipeline_hint_ready(&self, json: &str) -> bool {
        if json.len() > 64 * 1024 {
            return false;
        }
        serde_json::from_str(json)
            .ok()
            .and_then(|value| engine_model::RenderPipeline::parse_value(value).ok())
            .is_some_and(|config| self.allocation_ready(&config))
    }
    /// Compile every lazily created pipeline, so the first frame that needs one
    /// does not stall; hosts call it behind a splash screen. Returns how many
    /// pipelines it compiled (each also counts in `pipeline_prepares`). All post
    /// pipelines are created in `create`; the scene pipelines for the sRGB
    /// accumulation (pixel mode, `hdr: off`, `tone_mapping: none`) are compiled here,
    /// together with the outline dilation pipeline for that format and the
    /// weighted-transparency pipelines.
    pub fn prewarm(&mut self) -> Result<usize, RenderError> {
        Ok((self.ensure_srgb_pipelines() + self.ensure_oit_pipelines()) as usize)
    }
    pub(super) fn stage_render_pipeline(
        &mut self,
        config: engine_model::RenderPipeline,
        manual: bool,
    ) -> Result<Admission, RenderError> {
        self.stage_render_pipeline_targets(config, manual, Default::default())
    }
    pub(super) fn stage_render_pipeline_targets(
        &mut self,
        config: engine_model::RenderPipeline,
        manual: bool,
        outlines: outline::Requirements,
    ) -> Result<Admission, RenderError> {
        config.validate().map_err(error)?;
        let mut key = self.allocation_key(&config).map_err(error)?;
        self.validate_post_materials(&config.post)?;
        key.outline_targets = outlines.targets;
        key.outline_normals = outlines.normals;
        let mut cache = self.render_cache.borrow_mut();
        cache.generation = cache.generation.wrapping_add(1);
        let generation = cache.generation;
        if cache.prepared.iter().any(|prepared| prepared.key == key) {
            // The allocation exists; only the live configuration changes.
            if manual {
                let shared = Rc::new(config);
                cache.presentation_config = Rc::clone(&shared);
                cache.manual = shared;
                cache.manual_key = key;
            }
            return Ok(platform::ready(None));
        }
        let bytes = post::validate_allocation(&key, self.max_dimension).map_err(error)?;
        let retained: u64 = cache.prepared.iter().map(|entry| entry.bytes).sum();
        if retained + cache.pending_bytes + bytes > post::MAX_TARGET_BYTES * 2 {
            return Err(error("Staged and retained render targets exceed 512 MiB"));
        }
        cache.pending_bytes += bytes;
        drop(cache);
        let allocation = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        if key.accumulation == post::Accumulation::Rgba8UnormSrgb {
            self.ensure_srgb_pipelines();
        }
        if key.msaa_samples == 4 {
            self.ensure_msaa_pipelines(key.accumulation);
        }
        if key.transparency == engine_model::TransparencyMode::Weighted {
            self.ensure_oit_pipelines();
        }
        let candidate = post::prepare(
            &self.device,
            &self.post_passes,
            key.clone(),
            self.max_dimension,
        )
        .expect("allocation descriptor was validated before reservation");
        self.render_cache.borrow_mut().note_allocation(bytes);
        let checked = scope.pop();
        let allocated = allocation.pop();
        let state = self.render_cache.clone();
        let cancelled = state.clone();
        let mut reservation = platform::Reservation::new(move || {
            cancelled.borrow_mut().pending_bytes -= bytes;
        });
        Ok(platform::admission(async move {
            let failure = checked.await;
            let allocation_failure = allocated.await;
            let mut cache = state.borrow_mut();
            cache.pending_bytes -= bytes;
            reservation.disarm();
            if let Some(failure) = failure.or(allocation_failure) {
                return Err(error(format!(
                    "Render configuration GPU admission failed: {failure}"
                )));
            }
            if cache.generation != generation {
                return Err(error("Render configuration preparation was superseded"));
            }
            if manual {
                let shared = Rc::new(config);
                cache.presentation_config = Rc::clone(&shared);
                cache.manual = shared;
                cache.manual_key = key;
            }
            cache.commit(candidate);
            Ok(None)
        }))
    }
}
