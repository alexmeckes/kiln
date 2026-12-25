//! Per-view lighting/camera uniform upload and directional/local shadow passes.
use super::super::*;

pub(super) struct ShadowPlan {
    pub(super) uniforms: Uniforms,
    pub(super) local_plan: local_shadows::Plan,
    pub(super) tiled_lights: Vec<lighting::LightUniform>,
    pub(super) cascade_count: u32,
    pub(super) directional_size: u32,
    pub(super) directional_w: u32,
    pub(super) directional_h: u32,
    pub(super) casters: bool,
    pub(super) light_projection: Mat4,
    pub(super) light_projection_far: Mat4,
}

#[inline]
fn mat4_to_bits(m: &[[f32; 4]; 4]) -> [[u32; 4]; 4] {
    m.map(|c| c.map(f32::to_bits))
}

pub(super) struct ViewLightingInputs<'a> {
    pub(super) exclude_view_textures: bool,
    pub(super) presence: EntityPresence,
    pub(super) lighting2d_active: bool,
    pub(super) lighting2d_scratch: Option<&'a lighting2d::Uniforms>,
}

pub(super) struct ShadowSceneData<'a> {
    pub(super) batches: &'a [Batch],
    pub(super) instances: &'a [Instance],
    pub(super) instance_world_bounds: &'a [(Vec3, Vec3)],
    /// Pre-extracted directional + local shadow frustum planes when already computed
    /// for skin visibility culling (layout: `[dir_0, (dir_1 if cascade_count==2), local_0..]`).
    pub(super) precomputed_frustums: &'a [gpu_bounds::FrustumPlanes],
}

pub(super) struct ShadowPassScratch<'a> {
    pub(super) visible_shadow: &'a mut Vec<(usize, bool)>,
    pub(super) shadow_frustum_visible: &'a mut Vec<(usize, bool)>,
    pub(super) shadow_frustums: &'a mut Vec<ShadowFrustumWork>,
    pub(super) shadow_cull_frustums: &'a mut Vec<gpu_cull::ShadowCullFrustum>,
    pub(super) visible_instances: &'a mut Vec<u32>,
    pub(super) bundle_ops: &'a mut Vec<render_bundle::BundleDrawOp>,
    pub(super) bundle_op_batches: &'a mut Vec<usize>,
}

impl SceneRenderer {
    pub(super) fn prepare_lighting_and_uniforms(
        &mut self,
        entities: &[RenderEntity],
        mesh_particles: &[RenderEntity],
        batches: &[Batch],
        lighting: ViewLightingInputs<'_>,
        open_encoder: &mut Option<wgpu::CommandEncoder>,
        prior_view_in_encoder: &mut bool,
    ) -> Result<ShadowPlan, RenderError> {
        let ViewLightingInputs {
            exclude_view_textures,
            presence,
            lighting2d_active,
            lighting2d_scratch,
        } = lighting;
        let tiled_mode = self.tiled_lighting_enabled();
        let (lights, tiled_lights, light_count, local_plan) = if presence.light {
            let entities_ptr = entities.as_ptr() as usize;
            let entities_len = entities.len();
            if let Some(cached) = &self.frame_lights
                && cached.entities_ptr == entities_ptr
                && cached.entities_len == entities_len
                && cached.tiled_mode == tiled_mode
            {
                (
                    cached.lights,
                    cached.tiled_lights.clone(),
                    cached.light_count,
                    cached.local_plan.clone(),
                )
            } else {
                let slice = &entities[presence.first_light.min(entities.len())..];
                if tiled_mode {
                    let (extracted_tiled, local_plan) = lighting::extract_tiled_with_local_plan(
                        slice,
                        crate::tiled_lighting::MAX_TILED_LIGHTS,
                    )
                    .map_err(error)?;
                    let mut ubo_lights = [lighting::LightUniform::default(); lighting::MAX_LIGHTS];
                    let copy_len = extracted_tiled.len().min(lighting::MAX_LIGHTS);
                    ubo_lights[..copy_len].copy_from_slice(&extracted_tiled[..copy_len]);
                    let light_count = extracted_tiled.len();
                    self.frame_lights = Some(FrameLightsCache {
                        entities_ptr,
                        entities_len,
                        tiled_mode: true,
                        lights: ubo_lights,
                        tiled_lights: extracted_tiled.clone(),
                        light_count,
                        local_plan: local_plan.clone(),
                    });
                    (ubo_lights, extracted_tiled, light_count, local_plan)
                } else {
                    let (lights, light_count, local_plan) =
                        lighting::extract_with_local_plan(slice).map_err(error)?;
                    self.frame_lights = Some(FrameLightsCache {
                        entities_ptr,
                        entities_len,
                        tiled_mode: false,
                        lights,
                        tiled_lights: Vec::new(),
                        light_count,
                        local_plan: local_plan.clone(),
                    });
                    (lights, Vec::new(), light_count, local_plan)
                }
            }
        } else {
            (
                [lighting::LightUniform::default(); lighting::MAX_LIGHTS],
                Vec::new(),
                0,
                local_shadows::Plan {
                    projections: [Mat4::IDENTITY.to_cols_array_2d(); local_shadows::MAX_FACES],
                    faces: 0,
                },
            )
        };
        self.local_shadow_faces = if self.shadows { local_plan.faces } else { 0 };
        // The shadow maps exist from the first frame that samples them.
        let (cascade_count, directional_size, directional_w, directional_h) =
            self.directional_shadow_layout(self.shadow_settings.as_ref());
        let has_vat_shadow_casters = self
            .vat_prepared_draws
            .iter()
            .any(|d| d.cast_shadows && d.instance_count > 0);
        let casters = batches
            .iter()
            .any(|batch| !batch.blended && batch.casts_shadow)
            || has_vat_shadow_casters;
        // An authored box is fixed in the world; without one the box refits to the
        // scene every frame. Skip scene_bounds entirely when no directional shadows cast.
        let (light_projection, light_projection_far) = if !(self.shadows && casters) {
            (Mat4::IDENTITY, Mat4::IDENTITY)
        } else if let Some(shadow) = &self.shadow_settings {
            if cascade_count == 2 {
                stability::authored_cascade_projections(
                    shadow,
                    self.light_direction,
                    self.effective_camera().target,
                    directional_size,
                )
            } else {
                (
                    stability::authored_projection(shadow, self.light_direction),
                    Mat4::IDENTITY,
                )
            }
        } else {
            let (mut min, mut max) = self.scene_bounds_iter(
                entities
                    .iter()
                    .filter(|e| !(exclude_view_textures && e.view_texture.is_some()))
                    .chain(mesh_particles),
            );
            if has_vat_shadow_casters && let Some((vat_min, vat_max)) = self.vat_shadow_bounds {
                min = min.min(vat_min);
                max = max.max(vat_max);
            }
            let center = (min + max) * 0.5;
            let radius = ((max - min).length() * 0.5).max(2.);
            let light_eye = center + self.light_direction * (radius * 2. + 10.);
            let light_up = if self.light_direction.y.abs() > 0.98 {
                Vec3::Z
            } else {
                Vec3::Y
            };
            (
                Mat4::orthographic_rh(-radius, radius, -radius, radius, 0.1, radius * 4. + 20.)
                    * Mat4::look_at_rh(light_eye, center, light_up),
                Mat4::IDENTITY,
            )
        };
        self.ensure_shadow_targets(
            (self.shadows && casters).then_some((directional_w, directional_h)),
            self.local_shadow_faces > 0,
        );
        self.note_shadow_frame(
            self.shadow_settings.is_some(),
            directional_size,
            cascade_count,
        );
        self.light_count = light_count;
        let uniforms = Uniforms {
            lights_info: [
                light_count.min(lighting::MAX_LIGHTS) as f32,
                self.ibl_specular,
                self.presentation_time,
                self.shadow_settings.map_or(1.0, |s| s.pcf_radius),
            ],
            lights,
            local_projections: local_plan.projections,
            sky_zenith: [
                self.sky_settings.zenith_color[0],
                self.sky_settings.zenith_color[1],
                self.sky_settings.zenith_color[2],
                if self.sky_settings.enabled { 1.0 } else { 0.0 },
            ],
            sky_horizon: [
                self.sky_settings.horizon_color[0],
                self.sky_settings.horizon_color[1],
                self.sky_settings.horizon_color[2],
                self.fog_start_distance,
            ],
            sky_ground: [
                self.sky_settings.ground_color[0],
                self.sky_settings.ground_color[1],
                self.sky_settings.ground_color[2],
                self.fog_sun_scatter,
            ],
            light_projection_far: light_projection_far.to_cols_array_2d(),
            shadow_cascade: [
                cascade_count as f32,
                self.shadow_settings.map_or(0.1, |s| s.cascade_blend),
                1. / directional_w as f32,
                1. / directional_h as f32,
            ],
            env_fx: [
                self.hemisphere_ambient,
                self.specular_aa,
                self.contact_shadow,
                self.edge_glow,
            ],
            wind_params: self.moldpack_wind.to_uniform_vec4(),
            view_projection: self.view_projection.to_cols_array_2d(),
            light_projection: light_projection.to_cols_array_2d(),
            eye: self.effective_camera().eye().extend(1.).to_array(),
            light_direction: self
                .light_direction
                .extend(self.fog_height_falloff)
                .to_array(),
            light_color: self.light_color.extend(self.fog_base_height).to_array(),
            ambient_exposure: self.ambient.extend(self.exposure).to_array(),
            fog_color_density: self.fog_color.extend(self.fog_density).to_array(),
            settings: [
                1. / directional_size as f32,
                0., // All scene blending happens in the sRGB offscreen target's linear space.
                if self.shadows { 1. } else { 0. },
                1. / self.shadow_size as f32,
            ],
        };
        if self.active_camera_slot == 0 {
            let camera_unchanged = self
                .camera_uniforms_uploaded
                .as_deref()
                .is_some_and(|prev| bytemuck::bytes_of(prev) == bytemuck::bytes_of(&uniforms));
            if !camera_unchanged {
                self.queue
                    .write_buffer(&self.camera_buffer, 0, bytemuck::bytes_of(&uniforms));
                if let Some(cached) = self.camera_uniforms_uploaded.as_deref_mut() {
                    *cached = uniforms;
                } else {
                    self.camera_uniforms_uploaded = Some(Box::new(uniforms));
                }
                #[cfg(all(test, not(target_arch = "wasm32")))]
                {
                    self.camera_uniform_uploads += 1;
                }
            }
        } else {
            let slot_idx = (self.active_camera_slot - 1) as usize;
            while self.secondary_camera_uniforms.len() <= slot_idx {
                let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Secondary view camera uniforms"),
                    size: std::mem::size_of::<Uniforms>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Secondary view camera binding"),
                    layout: &self.camera_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: self.lighting2d_buffer.as_entire_binding(),
                        },
                    ],
                });
                self.secondary_camera_uniforms.push((buffer, group, None));
            }
            let (buffer, _, uploaded) = &mut self.secondary_camera_uniforms[slot_idx];
            let camera_unchanged = uploaded
                .as_deref()
                .is_some_and(|prev| bytemuck::bytes_of(prev) == bytemuck::bytes_of(&uniforms));
            if !camera_unchanged {
                self.queue
                    .write_buffer(buffer, 0, bytemuck::bytes_of(&uniforms));
                if let Some(cached) = uploaded.as_deref_mut() {
                    *cached = uniforms;
                } else {
                    *uploaded = Some(Box::new(uniforms));
                }
                #[cfg(all(test, not(target_arch = "wasm32")))]
                {
                    self.camera_uniform_uploads += 1;
                }
            }
        }
        if lighting2d_active {
            let lighting2d = lighting2d_scratch.expect("active lighting2d scratch");
            let unchanged = self
                .lighting2d_uploaded
                .as_deref()
                .is_some_and(|prev| bytemuck::bytes_of(prev) == bytemuck::bytes_of(lighting2d));
            if !unchanged {
                if *prior_view_in_encoder {
                    self.flush_open_encoder(open_encoder);
                    *prior_view_in_encoder = false;
                }
                self.queue
                    .write_buffer(&self.lighting2d_buffer, 0, bytemuck::bytes_of(lighting2d));
                if let Some(cached) = self.lighting2d_uploaded.as_deref_mut() {
                    *cached = *lighting2d;
                } else {
                    self.lighting2d_uploaded = Some(Box::new(*lighting2d));
                }
                #[cfg(test)]
                {
                    self.lighting2d_uploads += 1;
                }
            }
            self.lighting2d_counts = [
                lighting2d.ambient_count[3] as usize,
                lighting2d.counts[1] as usize,
                lighting2d.counts[0] as usize,
            ];
        } else {
            if self.lighting2d_uploaded.is_some() {
                if *prior_view_in_encoder {
                    self.flush_open_encoder(open_encoder);
                    *prior_view_in_encoder = false;
                }
                let default_lighting2d = lighting2d::Uniforms::default();
                self.queue.write_buffer(
                    &self.lighting2d_buffer,
                    0,
                    bytemuck::bytes_of(&default_lighting2d),
                );
                self.lighting2d_uploaded = None;
                #[cfg(test)]
                {
                    self.lighting2d_uploads += 1;
                }
            }
            self.lighting2d_counts = [0; 3];
        }
        Ok(ShadowPlan {
            uniforms,
            local_plan,
            tiled_lights,
            cascade_count,
            directional_size,
            directional_w,
            directional_h,
            casters,
            light_projection,
            light_projection_far,
        })
    }

    /// Synchronize the exact shadow-caster batch descriptor snapshot with zero heap
    /// allocations in steady state, bumping `shadow_cache.scene_caster_revision` only
    /// when any shadow-casting batch's geometry, static buffer, range, LOD chain,
    /// skin pose revision, alpha-cutout state, or custom program changed.
    /// Returns `(scene_caster_revision, has_program_caster, uses_view_texture)`.
    fn sync_scene_caster_revision(
        &mut self,
        batches: &[Batch],
        camera_eye_bits: [u32; 3],
        presentation_time_bits: u32,
    ) -> (u64, bool, bool) {
        self.shadow_cache.scratch_scene_batches.clear();
        self.shadow_cache.scratch_scene_programs.clear();
        let mut has_program_caster = false;
        let mut uses_view_texture = false;
        let mask_bits = 1.0f32.to_bits();
        for batch in batches {
            if batch.blended || !batch.casts_shadow {
                continue;
            }
            let (lod_count, lod_geometries, lod_thresholds_bits, eye_bits) =
                if let Some(chain) = batch.lod_chain {
                    (
                        chain.count,
                        chain.geometries,
                        chain.thresholds.map(f32::to_bits),
                        camera_eye_bits,
                    )
                } else {
                    (
                        0,
                        [Geometry::Cube; MAX_BATCH_LODS],
                        [0; MAX_BATCH_LODS],
                        [0; 3],
                    )
                };
            let (skin_slot, skin_pose_revision) = match batch.skin {
                Some(slot_id) => (slot_id as u32, self.skin_pool.slot_pose_revision(slot_id)),
                None => (u32::MAX, 0),
            };
            let alpha_mode_bits = batch.material.parameters[4];
            let alpha_cutoff_bits = batch.material.parameters[5];
            let is_masked = alpha_mode_bits == mask_bits;
            let has_program = batch.material.program.is_some();
            let (base_color_texture, base_uv_transform) = if is_masked || has_program {
                let tex = batch.material.textures[0];
                uses_view_texture |= matches!(tex, TextureKey::View(_));
                let mut uv = [0u32; 8];
                uv.copy_from_slice(&batch.material.parameters[12..20]);
                (tex, uv)
            } else {
                (TextureKey::White, [0; 8])
            };
            let batch_ordinal = self.shadow_cache.scratch_scene_batches.len() as u32;
            self.shadow_cache
                .scratch_scene_batches
                .push(ShadowCasterBatchDesc {
                    geometry: batch.geometry,
                    static_buffer_id: batch.static_buffer_id,
                    start: batch.start,
                    end: batch.end,
                    lod_count,
                    lod_geometries,
                    lod_thresholds_bits,
                    camera_eye_bits: eye_bits,
                    skin_slot,
                    skin_pose_revision,
                    morph: batch.morph,
                    alpha_mode_bits,
                    alpha_cutoff_bits,
                    base_color_texture,
                    base_uv_transform,
                    has_program,
                });
            if let Some(program) = batch.material.program {
                has_program_caster = true;
                for tex in batch.material.program_textures {
                    uses_view_texture |= matches!(tex, TextureKey::View(_));
                }
                let emissive = [
                    batch.material.parameters[0],
                    batch.material.parameters[1],
                    batch.material.parameters[2],
                ];
                self.shadow_cache
                    .scratch_scene_programs
                    .push(ShadowProgramCasterDesc {
                        batch_ordinal,
                        program,
                        emissive,
                        parameters: batch.material.program_parameters,
                        textures: batch.material.program_textures,
                        data: batch.material.program_data,
                        presentation_time_bits,
                    });
            }
        }
        if self.shadow_cache.scratch_scene_batches != self.shadow_cache.cached_scene_batches
            || self.shadow_cache.scratch_scene_programs != self.shadow_cache.cached_scene_programs
        {
            std::mem::swap(
                &mut self.shadow_cache.scratch_scene_batches,
                &mut self.shadow_cache.cached_scene_batches,
            );
            std::mem::swap(
                &mut self.shadow_cache.scratch_scene_programs,
                &mut self.shadow_cache.cached_scene_programs,
            );
            self.shadow_cache.scene_caster_revision =
                self.shadow_cache.scene_caster_revision.wrapping_add(1);
        }
        (
            self.shadow_cache.scene_caster_revision,
            has_program_caster,
            uses_view_texture,
        )
    }

    pub(super) fn encode_shadow_passes(
        &mut self,
        open_encoder: &mut Option<wgpu::CommandEncoder>,
        prior_view_in_encoder: &mut bool,
        plan: &ShadowPlan,
        scene: ShadowSceneData<'_>,
        scratch: ShadowPassScratch<'_>,
    ) {
        let ShadowSceneData {
            batches,
            instances,
            instance_world_bounds,
            precomputed_frustums,
        } = scene;
        let ShadowPassScratch {
            visible_shadow,
            shadow_frustum_visible,
            shadow_frustums,
            shadow_cull_frustums,
            visible_instances,
            bundle_ops,
            bundle_op_batches,
        } = scratch;
        self.shadow_culled_draws = 0;
        self.shadow_culled_instances = 0;
        self.local_shadow_culled_draws = 0;
        self.local_shadow_culled_instances = 0;
        self.vat_last_shadow_draws = 0;
        self.vat_last_shadow_instances = 0;
        let has_vat_shadow_casters = self
            .vat_prepared_draws
            .iter()
            .any(|d| d.cast_shadows && d.instance_count > 0);
        if self.vat_shadow_revision != self.vat_shadow_cached_revision {
            self.shadow_cache.invalidate_directional(false);
            self.vat_shadow_cached_revision = self.vat_shadow_revision;
        }
        if !self.shadows {
            self.shadow_cache.invalidate_all();
            return;
        }
        if plan.cascade_count < 2 {
            self.shadow_cache.directional_cascades[1] = None;
        }
        for slot in &mut self.shadow_cache.local_faces[self.local_shadow_faces..] {
            *slot = None;
        }

        let camera_eye = self.effective_camera().eye();
        let camera_eye_bits = camera_eye.to_array().map(f32::to_bits);
        let presentation_time_bits = plan.uniforms.lights_info[2].to_bits();
        let cache_enabled = self.shadow_cache.enabled;
        let (scene_caster_revision, has_program_caster, uses_view_texture) = if plan.casters {
            if cache_enabled {
                if self.frame_prep.opaque_batches_final
                    && !self.frame_prep.has_lod_chain
                    && let Some(cached) = self.frame_prep.scene_caster_cache
                {
                    cached
                } else {
                    let res = self.sync_scene_caster_revision(
                        batches,
                        camera_eye_bits,
                        presentation_time_bits,
                    );
                    if self.frame_prep.opaque_batches_final && !self.frame_prep.has_lod_chain {
                        self.frame_prep.scene_caster_cache = Some(res);
                    }
                    res
                }
            } else {
                let has_prog = batches
                    .iter()
                    .any(|b| !b.blended && b.casts_shadow && b.material.program.is_some());
                (0, has_prog, false)
            }
        } else {
            (0, false, false)
        };
        let cache_active = cache_enabled && !uses_view_texture;
        let gpu_cull_active = self.gpu_cull.as_ref().is_some_and(|c| c.enabled);
        let programs_epoch = self.programs.borrow().epoch;
        let base_dir_key = ShadowTileKey {
            projection_bits: [[0; 4]; 4],
            scene_caster_revision,
            opaque_instance_data_revision: self.opaque_instance_data_revision,
            instance_buffer_generation: self.instance_buffer_generation,
            target_generation: self.shadow_cache.directional_target_generation,
            target_dims: [plan.directional_w, plan.directional_h],
            cascade_count: plan.cascade_count,
            geometry_generation: self.geometry_generation,
            material_alpha_test_generation: self.material_alpha_test_generation,
            skin_pool_generation: self.skin_pool_generation,
            morph_pool_generation: self.morph_pool_generation,
            morph_data_revision: self.morph_data_revision,
            instance_set_generation: self.instance_set_generation,
            programs_epoch,
            gpu_cull_active,
        };
        let base_local_key = ShadowTileKey {
            target_generation: self.shadow_cache.local_target_generation,
            target_dims: [self.shadow_size, self.shadow_size],
            cascade_count: 1,
            ..base_dir_key
        };

        // Resolve per-cascade and per-face cache hits BEFORE querying BVH, uploading
        // uniforms, or dispatching shadow GPU compute culling. Clean tiles do zero work.
        shadow_frustum_visible.clear();
        shadow_frustums.clear();
        shadow_cull_frustums.clear();

        let mut dir_hit: [Option<(u32, u32)>; 2] = [None; 2];
        let mut dir_miss: [Option<(usize, ShadowTileKey)>; 2] = [None; 2];
        let mut local_hit: [Option<(u32, u32)>; local_shadows::MAX_FACES] =
            [None; local_shadows::MAX_FACES];
        let mut local_miss: [Option<(usize, ShadowTileKey)>; local_shadows::MAX_FACES] =
            [None; local_shadows::MAX_FACES];

        if plan.casters {
            let dir_projections = [plan.light_projection, plan.light_projection_far];
            let dir_slots = [
                render_bundle::ShadowBundleSlot::DirectionalCascade0,
                render_bundle::ShadowBundleSlot::DirectionalCascade1,
            ];
            for c in 0..plan.cascade_count as usize {
                let projection = dir_projections[c];
                let mut candidate = base_dir_key;
                candidate.projection_bits = mat4_to_bits(&projection.to_cols_array_2d());
                if cache_active
                    && self.shadow_cache.directional_initialized
                    && let Some(cached) = self.shadow_cache.directional_cascades[c]
                    && cached.key == candidate
                {
                    dir_hit[c] = Some((cached.culled_draws, cached.culled_instances));
                    continue;
                }
                let frustum = precomputed_frustums
                    .get(c)
                    .copied()
                    .unwrap_or_else(|| gpu_bounds::FrustumPlanes::new(projection));
                let (bvh_culled_draws, bvh_culled_instances) =
                    self.scene_bvh
                        .query_shadow_batches(&frustum, batches, visible_shadow);
                if visible_shadow.len() > 1 {
                    visible_shadow.sort_unstable_by_key(|&(idx, _)| {
                        (!super::is_depth_only_shadow_batch(&batches[idx]), idx)
                    });
                }
                let visible_start = shadow_frustum_visible.len();
                shadow_frustum_visible.extend_from_slice(visible_shadow);
                let visible_end = shadow_frustum_visible.len();
                let frustum_idx = shadow_frustums.len();
                shadow_frustums.push(ShadowFrustumWork {
                    slot: dir_slots[c],
                    projection,
                    frustum,
                    visible_start,
                    visible_end,
                    bvh_culled_draws,
                    bvh_culled_instances,
                });
                shadow_cull_frustums.push(gpu_cull::ShadowCullFrustum {
                    frustum,
                    visible_start,
                    visible_end,
                });
                dir_miss[c] = Some((frustum_idx, candidate));
            }

            for index in 0..self.local_shadow_faces {
                let raw_proj = plan.local_plan.projections[index];
                let mut candidate = base_local_key;
                candidate.projection_bits = mat4_to_bits(&raw_proj);
                if cache_active
                    && self.shadow_cache.local_initialized
                    && let Some(cached) = self.shadow_cache.local_faces[index]
                    && cached.key == candidate
                {
                    local_hit[index] = Some((cached.culled_draws, cached.culled_instances));
                    continue;
                }
                let projection = Mat4::from_cols_array_2d(&raw_proj);
                let frustum = precomputed_frustums
                    .get(plan.cascade_count as usize + index)
                    .copied()
                    .unwrap_or_else(|| gpu_bounds::FrustumPlanes::new(projection));
                let (bvh_culled_draws, bvh_culled_instances) =
                    self.scene_bvh
                        .query_shadow_batches(&frustum, batches, visible_shadow);
                if visible_shadow.len() > 1 {
                    visible_shadow.sort_unstable_by_key(|&(idx, _)| {
                        (!super::is_depth_only_shadow_batch(&batches[idx]), idx)
                    });
                }
                let visible_start = shadow_frustum_visible.len();
                shadow_frustum_visible.extend_from_slice(visible_shadow);
                let visible_end = shadow_frustum_visible.len();
                let frustum_idx = shadow_frustums.len();
                shadow_frustums.push(ShadowFrustumWork {
                    slot: render_bundle::ShadowBundleSlot::LocalFace(index as u8),
                    projection,
                    frustum,
                    visible_start,
                    visible_end,
                    bvh_culled_draws,
                    bvh_culled_instances,
                });
                shadow_cull_frustums.push(gpu_cull::ShadowCullFrustum {
                    frustum,
                    visible_start,
                    visible_end,
                });
                local_miss[index] = Some((frustum_idx, candidate));
            }
        }

        // Upload shadow-pass camera uniforms ONLY for dirty (cache-miss) cascades and faces.
        // Shadow shaders read only `light_projection` and (for custom programs) `lights_info.z`.
        let shadow_time = if has_program_caster {
            plan.uniforms.lights_info[2]
        } else {
            0.0
        };
        if plan.casters && plan.cascade_count == 2 {
            if dir_miss[1].is_some() {
                let (far_buffer, _) = self.far_shadow_uniforms.get_or_insert_with(|| {
                    let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Directional far cascade camera"),
                        size: std::mem::size_of::<Uniforms>() as u64,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Directional far cascade binding"),
                        layout: &self.camera_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: self.lighting2d_buffer.as_entire_binding(),
                            },
                        ],
                    });
                    (buffer, group)
                });
                let mut far_uniforms = Uniforms::zeroed();
                far_uniforms.light_projection = plan.light_projection_far.to_cols_array_2d();
                far_uniforms.lights_info[2] = shadow_time;
                far_uniforms.wind_params = self.moldpack_wind.to_uniform_vec4();
                let far_unchanged =
                    self.far_shadow_uniforms_uploaded
                        .as_deref()
                        .is_some_and(|prev| {
                            bytemuck::bytes_of(prev) == bytemuck::bytes_of(&far_uniforms)
                        });
                if !far_unchanged {
                    if *prior_view_in_encoder {
                        if let Some(enc) = open_encoder.take() {
                            self.queue.submit([enc.finish()]);
                            #[cfg(test)]
                            {
                                self.queue_submits += 1;
                            }
                        }
                        *prior_view_in_encoder = false;
                    }
                    self.queue
                        .write_buffer(far_buffer, 0, bytemuck::bytes_of(&far_uniforms));
                    if let Some(cached) = self.far_shadow_uniforms_uploaded.as_deref_mut() {
                        *cached = far_uniforms;
                    } else {
                        self.far_shadow_uniforms_uploaded = Some(Box::new(far_uniforms));
                    }
                    self.shadow_cache.shadow_uniform_uploads =
                        self.shadow_cache.shadow_uniform_uploads.saturating_add(1);
                } else {
                    self.shadow_cache.shadow_uniform_uploads_skipped = self
                        .shadow_cache
                        .shadow_uniform_uploads_skipped
                        .saturating_add(1);
                }
            } else {
                self.shadow_cache.shadow_uniform_uploads_skipped = self
                    .shadow_cache
                    .shadow_uniform_uploads_skipped
                    .saturating_add(1);
            }
        }

        if plan.casters && self.local_shadow_faces > 0 {
            let any_local_miss = local_miss[..self.local_shadow_faces]
                .iter()
                .any(Option::is_some);
            if any_local_miss {
                // Each face owns a persistent uniform buffer so queue writes never
                // alias across faces within one command buffer.
                while self.local_shadow_uniforms.len() < self.local_shadow_faces {
                    let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Local shadow face camera"),
                        size: std::mem::size_of::<Uniforms>() as u64,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Local shadow face binding"),
                        layout: &self.camera_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: self.lighting2d_buffer.as_entire_binding(),
                            },
                        ],
                    });
                    self.local_shadow_uniforms.push((buffer, group));
                    self.local_shadow_uniforms_uploaded.push(None);
                }
                for (index, projection) in plan
                    .local_plan
                    .projections
                    .iter()
                    .take(self.local_shadow_faces)
                    .enumerate()
                {
                    if local_miss[index].is_none() {
                        self.shadow_cache.shadow_uniform_uploads_skipped = self
                            .shadow_cache
                            .shadow_uniform_uploads_skipped
                            .saturating_add(1);
                        continue;
                    }
                    let mut face_uniforms = Uniforms::zeroed();
                    face_uniforms.light_projection = *projection;
                    face_uniforms.lights_info[2] = shadow_time;
                    face_uniforms.wind_params = self.moldpack_wind.to_uniform_vec4();
                    let face_unchanged = self.local_shadow_uniforms_uploaded[index]
                        .as_deref()
                        .is_some_and(|prev| {
                            bytemuck::bytes_of(prev) == bytemuck::bytes_of(&face_uniforms)
                        });
                    if !face_unchanged {
                        if *prior_view_in_encoder {
                            if let Some(enc) = open_encoder.take() {
                                self.queue.submit([enc.finish()]);
                                #[cfg(test)]
                                {
                                    self.queue_submits += 1;
                                }
                            }
                            *prior_view_in_encoder = false;
                        }
                        self.queue.write_buffer(
                            &self.local_shadow_uniforms[index].0,
                            0,
                            bytemuck::bytes_of(&face_uniforms),
                        );
                        if let Some(cached) =
                            self.local_shadow_uniforms_uploaded[index].as_deref_mut()
                        {
                            *cached = face_uniforms;
                        } else {
                            self.local_shadow_uniforms_uploaded[index] =
                                Some(Box::new(face_uniforms));
                        }
                        self.shadow_cache.shadow_uniform_uploads =
                            self.shadow_cache.shadow_uniform_uploads.saturating_add(1);
                    } else {
                        self.shadow_cache.shadow_uniform_uploads_skipped = self
                            .shadow_cache
                            .shadow_uniform_uploads_skipped
                            .saturating_add(1);
                    }
                }
            } else {
                self.shadow_cache.shadow_uniform_uploads_skipped = self
                    .shadow_cache
                    .shadow_uniform_uploads_skipped
                    .saturating_add(self.local_shadow_faces as u64);
            }
        }

        // Run unified GPU compute frustum culling ONLY across dirty shadow frustums.
        self.prepare_shadow_gpu_cull(
            open_encoder,
            prior_view_in_encoder,
            super::batches::ShadowGpuCullRequest {
                batches,
                shadow_cull_frustums,
                shadow_frustum_visible,
                instance_world_bounds,
                camera_eye,
            },
        );

        // Directional shadow depth pass: skip completely when all active cascades hit cache;
        // use `LoadOp::Load` + scissored depth-clear triangle when only a subset is dirty.
        if plan.casters {
            let active = plan.cascade_count as usize;
            let dirty_cascades = dir_miss[..active].iter().filter(|m| m.is_some()).count();
            let clean_cascades = active - dirty_cascades;
            if dirty_cascades == 0 {
                let mut culled_draws = 0u32;
                let mut culled_instances = 0u32;
                for (cd, ci) in dir_hit[..active].iter().flatten().copied() {
                    culled_draws = culled_draws.saturating_add(cd);
                    culled_instances = culled_instances.saturating_add(ci);
                }
                self.shadow_culled_draws = culled_draws;
                self.shadow_culled_instances = culled_instances;
                self.shadow_cache.shadow_passes_skipped_cached = self
                    .shadow_cache
                    .shadow_passes_skipped_cached
                    .saturating_add(1);
                self.shadow_cache.directional_cascades_skipped_cached = self
                    .shadow_cache
                    .directional_cascades_skipped_cached
                    .saturating_add(active as u64);
            } else {
                if has_vat_shadow_casters
                    && let (Some(vat_pipeline), Some(shadow_cameras)) =
                        (self.vat_pipeline.as_ref(), self.vat_shadow_cameras.as_ref())
                {
                    if *prior_view_in_encoder {
                        if let Some(enc) = open_encoder.take() {
                            self.queue.submit([enc.finish()]);
                            #[cfg(test)]
                            {
                                self.queue_submits += 1;
                            }
                        }
                        *prior_view_in_encoder = false;
                    }
                    let dir_projections = [plan.light_projection, plan.light_projection_far];
                    for (c, projection) in dir_projections.iter().take(active).enumerate() {
                        if dir_miss[c].is_some() {
                            vat_pipeline.update_camera_buffer(
                                &self.queue,
                                &shadow_cameras[c],
                                &crate::vat::VatCameraUniforms {
                                    view_projection: projection.to_cols_array_2d(),
                                    ..Default::default()
                                },
                            );
                        }
                    }
                }
                let full_clear = !self.shadow_cache.directional_initialized || clean_cascades == 0;
                let encoder = open_encoder.get_or_insert_with(|| {
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("Scene frame"),
                        })
                });
                let timestamp_writes = self
                    .gpu_profiler
                    .begin_pass(crate::gpu_profiler::PassCategory::Shadows);
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Directional shadow depth"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &self.shadow_depth,
                        depth_ops: Some(wgpu::Operations {
                            load: if full_clear {
                                wgpu::LoadOp::Clear(1.)
                            } else {
                                wgpu::LoadOp::Load
                            },
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes,
                    ..Default::default()
                });
                let mut culled_draws = 0u32;
                let mut culled_instances = 0u32;
                let tile = plan.directional_size as f32;
                for c in 0..active {
                    if let Some((cd, ci)) = dir_hit[c] {
                        culled_draws = culled_draws.saturating_add(cd);
                        culled_instances = culled_instances.saturating_add(ci);
                        self.shadow_cache.directional_cascades_skipped_cached = self
                            .shadow_cache
                            .directional_cascades_skipped_cached
                            .saturating_add(1);
                        continue;
                    }
                    if let Some((frustum_idx, tile_key)) = dir_miss[c] {
                        if plan.cascade_count == 2 {
                            let x_u = (c as u32) * plan.directional_size;
                            pass.set_viewport(x_u as f32, 0., tile, tile, 0., 1.);
                            pass.set_scissor_rect(
                                x_u,
                                0,
                                plan.directional_size,
                                plan.directional_size,
                            );
                        }
                        if !full_clear {
                            pass.set_pipeline(&self.shadow_clear_pipeline);
                            pass.draw(0..3, 0..1);
                        }
                        let (cd, ci) = self.draw_shadow_frustum_with_bundle(
                            &mut pass,
                            super::batches::ShadowFrustumBundleData {
                                frustum_idx,
                                work: &shadow_frustums[frustum_idx],
                                visible_shadow: shadow_frustum_visible,
                                batches,
                                instances,
                                instance_world_bounds,
                            },
                            super::batches::ShadowBundleScratch {
                                visible_instances,
                                bundle_ops,
                                bundle_op_batches,
                            },
                        );
                        culled_draws = culled_draws.saturating_add(cd);
                        culled_instances = culled_instances.saturating_add(ci);
                        if has_vat_shadow_casters
                            && let Some(vat_pipeline) = self.vat_pipeline.as_ref()
                        {
                            for draw in &self.vat_prepared_draws {
                                if !draw.cast_shadows || draw.instance_count == 0 {
                                    continue;
                                }
                                if let Some(loaded) = self.vat_atlases.get(&draw.atlas_id) {
                                    vat_pipeline.draw_shadow(
                                        &mut pass,
                                        &loaded.shadow_bind_groups[c],
                                        &loaded.gpu_mesh,
                                        &self.vat_instance_pool[draw.pool_slot],
                                        draw.instance_count,
                                    );
                                    self.vat_last_shadow_draws =
                                        self.vat_last_shadow_draws.saturating_add(1);
                                    self.vat_last_shadow_instances = self
                                        .vat_last_shadow_instances
                                        .saturating_add(draw.instance_count);
                                }
                            }
                        }
                        if cache_active {
                            self.shadow_cache.directional_cascades[c] = Some(CachedShadowTile {
                                key: tile_key,
                                culled_draws: cd,
                                culled_instances: ci,
                            });
                        }
                        self.shadow_cache.directional_cascades_rendered = self
                            .shadow_cache
                            .directional_cascades_rendered
                            .saturating_add(1);
                    }
                }
                drop(pass);
                self.shadow_cache.directional_initialized = true;
                self.shadow_cache.shadow_passes_rendered =
                    self.shadow_cache.shadow_passes_rendered.saturating_add(1);
                self.shadow_culled_draws = culled_draws;
                self.shadow_culled_instances = culled_instances;
                self.shadow_depth_dirty = true;
            }
        } else if self.shadow_depth_dirty {
            let encoder = open_encoder.get_or_insert_with(|| {
                self.device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("Scene frame"),
                    })
            });
            let timestamp_writes = self
                .gpu_profiler
                .begin_pass(crate::gpu_profiler::PassCategory::Shadows);
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Directional shadow depth"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes,
                ..Default::default()
            });
            self.shadow_depth_dirty = false;
            self.shadow_cache.invalidate_directional(false);
            self.shadow_cache.directional_initialized = true;
        }

        // Local shadow-atlas pass: skip completely when all active faces hit cache;
        // use `LoadOp::Load` + per-dirty-face depth-clear triangle when only a subset is dirty.
        if self.local_shadow_faces > 0 && (plan.casters || self.local_shadow_depth_dirty) {
            if plan.casters {
                let faces = self.local_shadow_faces;
                let dirty_faces = local_miss[..faces].iter().filter(|m| m.is_some()).count();
                let clean_faces = faces - dirty_faces;
                if dirty_faces == 0 {
                    let mut local_culled_draws = 0u32;
                    let mut local_culled_instances = 0u32;
                    for (cd, ci) in local_hit[..faces].iter().flatten().copied() {
                        local_culled_draws = local_culled_draws.saturating_add(cd);
                        local_culled_instances = local_culled_instances.saturating_add(ci);
                    }
                    self.local_shadow_culled_draws = local_culled_draws;
                    self.local_shadow_culled_instances = local_culled_instances;
                    self.shadow_cache.shadow_passes_skipped_cached = self
                        .shadow_cache
                        .shadow_passes_skipped_cached
                        .saturating_add(1);
                    self.shadow_cache.local_shadow_faces_skipped_cached = self
                        .shadow_cache
                        .local_shadow_faces_skipped_cached
                        .saturating_add(faces as u64);
                } else {
                    let full_clear = !self.shadow_cache.local_initialized || clean_faces == 0;
                    let encoder = open_encoder.get_or_insert_with(|| {
                        self.device
                            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                label: Some("Scene frame"),
                            })
                    });
                    let timestamp_writes = self
                        .gpu_profiler
                        .begin_pass(crate::gpu_profiler::PassCategory::Shadows);
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("Point, spot and rectangular shadow atlas"),
                        color_attachments: &[],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &self.local_shadow_depth,
                            depth_ops: Some(wgpu::Operations {
                                load: if full_clear {
                                    wgpu::LoadOp::Clear(1.)
                                } else {
                                    wgpu::LoadOp::Load
                                },
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes,
                        ..Default::default()
                    });
                    let mut local_culled_draws = 0u32;
                    let mut local_culled_instances = 0u32;
                    let tile_u = self.shadow_size / local_shadows::ATLAS_COLUMNS;
                    let size = tile_u as f32;
                    for index in 0..faces {
                        if let Some((cd, ci)) = local_hit[index] {
                            local_culled_draws = local_culled_draws.saturating_add(cd);
                            local_culled_instances = local_culled_instances.saturating_add(ci);
                            self.shadow_cache.local_shadow_faces_skipped_cached = self
                                .shadow_cache
                                .local_shadow_faces_skipped_cached
                                .saturating_add(1);
                            continue;
                        }
                        if let Some((frustum_idx, tile_key)) = local_miss[index] {
                            let tile_x = (index as u32 % local_shadows::ATLAS_COLUMNS) * tile_u;
                            let tile_y = (index as u32 / local_shadows::ATLAS_COLUMNS) * tile_u;
                            pass.set_viewport(tile_x as f32, tile_y as f32, size, size, 0., 1.);
                            pass.set_scissor_rect(tile_x, tile_y, tile_u, tile_u);
                            if !full_clear {
                                pass.set_pipeline(&self.shadow_clear_pipeline);
                                pass.draw(0..3, 0..1);
                            }
                            let (cd, ci) = self.draw_shadow_frustum_with_bundle(
                                &mut pass,
                                super::batches::ShadowFrustumBundleData {
                                    frustum_idx,
                                    work: &shadow_frustums[frustum_idx],
                                    visible_shadow: shadow_frustum_visible,
                                    batches,
                                    instances,
                                    instance_world_bounds,
                                },
                                super::batches::ShadowBundleScratch {
                                    visible_instances,
                                    bundle_ops,
                                    bundle_op_batches,
                                },
                            );
                            local_culled_draws = local_culled_draws.saturating_add(cd);
                            local_culled_instances = local_culled_instances.saturating_add(ci);
                            if cache_active {
                                self.shadow_cache.local_faces[index] = Some(CachedShadowTile {
                                    key: tile_key,
                                    culled_draws: cd,
                                    culled_instances: ci,
                                });
                            }
                            self.shadow_cache.local_shadow_faces_rendered = self
                                .shadow_cache
                                .local_shadow_faces_rendered
                                .saturating_add(1);
                        }
                    }
                    drop(pass);
                    self.shadow_cache.local_initialized = true;
                    self.shadow_cache.shadow_passes_rendered =
                        self.shadow_cache.shadow_passes_rendered.saturating_add(1);
                    self.local_shadow_culled_draws = local_culled_draws;
                    self.local_shadow_culled_instances = local_culled_instances;
                    self.local_shadow_depth_dirty = true;
                }
            } else {
                let encoder = open_encoder.get_or_insert_with(|| {
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("Scene frame"),
                        })
                });
                let timestamp_writes = self
                    .gpu_profiler
                    .begin_pass(crate::gpu_profiler::PassCategory::Shadows);
                let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Point, spot and rectangular shadow atlas"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &self.local_shadow_depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes,
                    ..Default::default()
                });
                self.local_shadow_depth_dirty = false;
                self.shadow_cache.invalidate_local(false);
                self.shadow_cache.local_initialized = true;
            }
        }
    }
}
