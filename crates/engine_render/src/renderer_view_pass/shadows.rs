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
    pub(super) retained_scene_bounds: Option<(Vec3, Vec3)>,
}

pub(super) struct ShadowSceneData<'a> {
    pub(super) batches: &'a [Batch],
    pub(super) instances: &'a [Instance],
    /// When `RetainedScene` is active, opaque instances reside in `(static_slice, dynamic_slice)`
    /// while any hybrid overlay opaque instances reside in `instances` starting at `overlay_instance_offset`.
    pub(super) retained_instances: Option<(&'a [Instance], &'a [Instance], usize)>,
    pub(super) instance_world_bounds: &'a [(Vec3, Vec3)],
    pub(super) dirty_aabb_slots: Option<&'a [u32]>,
    /// Pre-extracted directional + local shadow frustum planes when already computed
    /// for skin visibility culling (layout: `[dir_0, (dir_1 if cascade_count==2), local_0..]`).
    pub(super) precomputed_frustums: &'a [gpu_bounds::FrustumPlanes],
    /// Old world AABBs of entities promoted static -> dynamic since the last drawn frame (used to
    /// preserve unaffected static shadow tiles without re-rasterization).
    pub(super) promoted_old_aabbs: &'a [(Vec3, Vec3)],
    pub(super) static_promotion_only: bool,
}

#[inline]
fn mix_shadow_hash(state: &mut [u64; 2], word: u64) {
    state[0] = (state[0] ^ word).wrapping_mul(0x0000_0100_0000_01b3);
    state[1] = (state[1].rotate_left(13) ^ word.wrapping_add(0x9e37_79b9_7f4a_7c15))
        .wrapping_mul(0x517c_c1b7_2722_0a95);
}

#[inline]
fn mix_shadow_bytes(state: &mut [u64; 2], bytes: &[u8]) {
    let (chunks, rem) = bytes.as_chunks::<8>();
    for chunk in chunks {
        mix_shadow_hash(state, u64::from_le_bytes(*chunk));
    }
    if !rem.is_empty() {
        let mut tail = [0u8; 8];
        tail[..rem.len()].copy_from_slice(rem);
        mix_shadow_hash(state, u64::from_le_bytes(tail));
    }
}

struct DynamicTileSignatureInput<'a> {
    batches: &'a [Batch],
    instances: &'a [Instance],
    retained_instances: Option<(&'a [Instance], &'a [Instance], usize)>,
    instance_world_bounds: &'a [(Vec3, Vec3)],
    camera_eye_bits: [u32; 3],
    presentation_time_bits: u32,
}

#[inline]
fn lookup_shadow_instance<'a>(
    instances: &'a [Instance],
    retained: Option<(&'a [Instance], &'a [Instance], usize)>,
    idx: usize,
) -> Option<&'a Instance> {
    if let Some((stat, dyn_, overlay_offset)) = retained {
        if idx < stat.len() {
            stat.get(idx)
        } else if idx - stat.len() < dyn_.len() {
            dyn_.get(idx - stat.len())
        } else if idx >= overlay_offset {
            instances.get(idx - overlay_offset)
        } else {
            None
        }
    } else {
        instances.get(idx)
    }
}

#[derive(Clone, Copy)]
struct DirtyShadowTilePlan {
    static_work_idx: Option<usize>,
    dynamic_work_idx: Option<usize>,
    key: ShadowTileKey,
    static_key: StaticShadowTileKey,
    static_copy_reuse: bool,
    static_bake_needed: bool,
    cached_static_culled_draws: u32,
    cached_static_culled_instances: u32,
    empty_bvh_culled_draws: u32,
    empty_bvh_culled_instances: u32,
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
            retained_scene_bounds,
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
            let (mut min, mut max) = if let Some(bounds) = retained_scene_bounds
                && mesh_particles.is_empty()
                && !exclude_view_textures
            {
                bounds
            } else {
                self.scene_bounds_iter(
                    entities
                        .iter()
                        .filter(|e| !(exclude_view_textures && e.view_texture.is_some()))
                        .chain(mesh_particles),
                )
            };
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

    /// Synchronize the exact static shadow-caster batch descriptor snapshot with zero heap
    /// allocations in steady state, bumping `shadow_cache.static_caster_revision` ONLY
    /// when a static shadow-casting batch's geometry, static buffer, range, LOD chain,
    /// alpha-cutout state, or custom program changed.
    /// Returns `(static_caster_revision, has_program_caster, uses_view_texture)`.
    fn sync_static_caster_revision(
        &mut self,
        batches: &[Batch],
        camera_eye_bits: [u32; 3],
        presentation_time_bits: u32,
    ) -> (u64, bool, bool) {
        self.shadow_cache.scratch_static_batches.clear();
        self.shadow_cache.scratch_static_programs.clear();
        let mut has_program_caster = false;
        let mut uses_view_texture = false;
        let mask_bits = 1.0f32.to_bits();
        for batch in batches {
            if batch.blended || !batch.casts_shadow {
                continue;
            }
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
            if has_program {
                has_program_caster = true;
                for tex in batch.material.program_textures {
                    uses_view_texture |= matches!(tex, TextureKey::View(_));
                }
            }
            // Dynamic batches are hashed per-tile against each shadow frustum instead of
            // invalidating the global static caster revision!
            if batch.is_dynamic {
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
            let batch_ordinal = self.shadow_cache.scratch_static_batches.len() as u32;
            self.shadow_cache
                .scratch_static_batches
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
                let emissive = [
                    batch.material.parameters[0],
                    batch.material.parameters[1],
                    batch.material.parameters[2],
                ];
                self.shadow_cache
                    .scratch_static_programs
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
        if self.shadow_cache.scratch_static_batches != self.shadow_cache.cached_static_batches
            || self.shadow_cache.scratch_static_programs != self.shadow_cache.cached_static_programs
        {
            let cache = &mut self.shadow_cache;
            let only_instance_ranges = cache.scratch_static_programs
                == cache.cached_static_programs
                && cache.scratch_static_batches.len() == cache.cached_static_batches.len()
                && cache
                    .scratch_static_batches
                    .iter()
                    .zip(&cache.cached_static_batches)
                    .all(|(new, old)| {
                        new == old
                            || (new.static_buffer_id == 0
                                && *new
                                    == ShadowCasterBatchDesc {
                                        end: new.end,
                                        ..*old
                                    })
                    });
            if !only_instance_ranges {
                cache.other_caster_revision = cache.other_caster_revision.wrapping_add(1);
            }
            std::mem::swap(
                &mut self.shadow_cache.scratch_static_batches,
                &mut self.shadow_cache.cached_static_batches,
            );
            std::mem::swap(
                &mut self.shadow_cache.scratch_static_programs,
                &mut self.shadow_cache.cached_static_programs,
            );
            self.shadow_cache.static_caster_revision =
                self.shadow_cache.static_caster_revision.wrapping_add(1);
        }
        (
            self.shadow_cache.static_caster_revision,
            has_program_caster,
            uses_view_texture,
        )
    }

    /// Compute the exact per-tile dynamic shadow-caster signature over ONLY dynamic
    /// shadow casters whose world AABB intersects `frustum` (plus unbounded dynamic casters).
    /// Also populates `self.shadow_cache.scratch_dynamic_visible` with visible dynamic batches
    /// and returns `(signature, dyn_bvh_culled_draws, dyn_bvh_culled_instances)`.
    fn compute_dynamic_tile_signature(
        &mut self,
        frustum: &gpu_bounds::FrustumPlanes,
        input: &DynamicTileSignatureInput<'_>,
    ) -> (ShadowDynamicTileSignature, u32, u32) {
        let DynamicTileSignatureInput {
            batches,
            instances,
            retained_instances,
            instance_world_bounds,
            camera_eye_bits,
            presentation_time_bits,
        } = *input;
        let (dyn_cd, dyn_ci) = self.scene_bvh.query_dynamic_shadow_batches(
            frustum,
            batches,
            &mut self.shadow_cache.scratch_dynamic_visible,
        );
        if self.shadow_cache.scratch_dynamic_visible.is_empty() {
            return (ShadowDynamicTileSignature::EMPTY, dyn_cd, dyn_ci);
        }
        if self.shadow_cache.scratch_dynamic_visible.len() > 1 {
            self.shadow_cache
                .scratch_dynamic_visible
                .sort_unstable_by_key(|&(idx, _)| idx);
        }
        let mask_bits = 1.0f32.to_bits();
        let mut h = [0xcbf2_9ce4_8422_2325u64, 0x9e37_79b9_7f4a_7c15u64];
        let mut overlapping_instances = 0u32;
        let mut any_skin = false;
        let mut any_morph = false;

        for &(batch_idx, is_inside) in &self.shadow_cache.scratch_dynamic_visible {
            let batch = &batches[batch_idx];
            let whole_batch =
                is_inside || batch.world_bounds.is_none() || batch.static_instances.is_some();
            let mut batch_header_mixed = false;
            let mix_batch_header = |h: &mut [u64; 2], any_skin: &mut bool, any_morph: &mut bool| {
                mix_shadow_hash(h, batch.static_buffer_id);
                let geom_tag: (u64, u64, u64) = match batch.geometry {
                    Geometry::Cube => (0, 0, 0),
                    Geometry::Sphere => (1, 0, 0),
                    Geometry::Curved(k) => (2, k as u64, 0),
                    Geometry::Asset(id, part) => (3, u64::from(id.0), part as u64),
                    Geometry::Morphed(id, part, slot) => {
                        *any_morph = true;
                        (4, u64::from(id.0), ((part as u64) << 32) | u64::from(slot))
                    }
                    Geometry::Terrain(id, tier) => (5, u64::from(id.0), tier as u64),
                    Geometry::Procedural(id) => (6, u64::from(id.0), 0),
                };
                mix_shadow_hash(h, geom_tag.0);
                mix_shadow_hash(h, geom_tag.1);
                mix_shadow_hash(h, geom_tag.2);
                if let Some(chain) = batch.lod_chain {
                    mix_shadow_hash(h, u64::from(chain.count));
                    for t in chain.thresholds {
                        mix_shadow_hash(h, u64::from(t.to_bits()));
                    }
                    for c in camera_eye_bits {
                        mix_shadow_hash(h, u64::from(c));
                    }
                }
                if let Some(slot_id) = batch.skin {
                    *any_skin = true;
                    mix_shadow_hash(h, slot_id as u64);
                    mix_shadow_hash(h, self.skin_pool.slot_pose_revision(slot_id));
                }
                if let Some(m) = batch.morph {
                    *any_morph = true;
                    mix_shadow_hash(h, m.table_id);
                    mix_shadow_hash(h, u64::from(m.slot));
                }
                let alpha_mode = batch.material.parameters[4];
                let alpha_cutoff = batch.material.parameters[5];
                mix_shadow_hash(h, u64::from(alpha_mode));
                mix_shadow_hash(h, u64::from(alpha_cutoff));
                if alpha_mode == mask_bits || batch.material.program.is_some() {
                    let tex_tag: (u64, u64) = match batch.material.textures[0] {
                        TextureKey::White => (0, 0),
                        TextureKey::External(id) => (1, u64::from(id.0)),
                        TextureKey::Embedded(m, i) => (2, (u64::from(m.0) << 32) | u64::from(i)),
                        TextureKey::View(v) => (3, u64::from(v.0)),
                    };
                    mix_shadow_hash(h, tex_tag.0);
                    mix_shadow_hash(h, tex_tag.1);
                    for &uv in &batch.material.parameters[12..20] {
                        mix_shadow_hash(h, u64::from(uv));
                    }
                }
                if let Some(prog) = batch.material.program {
                    mix_shadow_hash(h, u64::from(prog.0));
                    mix_shadow_hash(h, u64::from(presentation_time_bits));
                    for &p in &batch.material.parameters[0..3] {
                        mix_shadow_hash(h, u64::from(p));
                    }
                    for &p in &batch.material.program_parameters {
                        mix_shadow_hash(h, u64::from(p));
                    }
                    for &d in &batch.material.program_data {
                        mix_shadow_hash(h, u64::from(d));
                    }
                }
            };

            if whole_batch {
                let count = batch.end.saturating_sub(batch.start);
                if count == 0 {
                    continue;
                }
                mix_batch_header(&mut h, &mut any_skin, &mut any_morph);
                overlapping_instances = overlapping_instances.saturating_add(count);
                if batch.static_instances.is_none() {
                    for inst_idx in batch.start..batch.end {
                        if let Some(inst) =
                            lookup_shadow_instance(instances, retained_instances, inst_idx as usize)
                        {
                            mix_shadow_bytes(&mut h, bytemuck::bytes_of(inst));
                        }
                    }
                } else {
                    mix_shadow_hash(&mut h, u64::from(batch.start));
                    mix_shadow_hash(&mut h, u64::from(batch.end));
                }
            } else {
                for inst_idx in batch.start..batch.end {
                    let overlaps = instance_world_bounds
                        .get(inst_idx as usize)
                        .is_none_or(|&(lo, hi)| frustum.intersects_aabb(lo, hi));
                    if !overlaps {
                        continue;
                    }
                    if !batch_header_mixed {
                        mix_batch_header(&mut h, &mut any_skin, &mut any_morph);
                        batch_header_mixed = true;
                    }
                    overlapping_instances = overlapping_instances.saturating_add(1);
                    if let Some(inst) =
                        lookup_shadow_instance(instances, retained_instances, inst_idx as usize)
                    {
                        mix_shadow_bytes(&mut h, bytemuck::bytes_of(inst));
                    }
                }
            }
        }

        if overlapping_instances == 0 {
            return (ShadowDynamicTileSignature::EMPTY, dyn_cd, dyn_ci);
        }
        (
            ShadowDynamicTileSignature {
                overlapping_instances,
                content_hash: h,
                skin_pool_generation: if any_skin {
                    self.skin_pool_generation
                } else {
                    0
                },
                morph_pool_generation: if any_morph {
                    self.morph_pool_generation
                } else {
                    0
                },
                morph_data_revision: if any_morph {
                    self.morph_data_revision
                } else {
                    0
                },
            },
            dyn_cd,
            dyn_ci,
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
            retained_instances,
            instance_world_bounds,
            dirty_aabb_slots,
            precomputed_frustums,
            promoted_old_aabbs,
            static_promotion_only,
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
            self.shadow_cache.static_directional_cascades[1] = None;
        }
        for slot in &mut self.shadow_cache.local_faces[self.local_shadow_faces..] {
            *slot = None;
        }
        for slot in &mut self.shadow_cache.static_local_faces[self.local_shadow_faces..] {
            *slot = None;
        }

        let camera_eye = self.effective_camera().eye();
        let camera_eye_bits = camera_eye.to_array().map(f32::to_bits);
        let presentation_time_bits = plan.uniforms.lights_info[2].to_bits();
        let cache_enabled = self.shadow_cache.enabled;
        let (static_caster_revision, has_program_caster, uses_view_texture) = if plan.casters {
            if cache_enabled {
                if self.frame_prep.opaque_batches_final
                    && !self.frame_prep.has_lod_chain
                    && let Some(cached) = self.frame_prep.scene_caster_cache
                {
                    cached
                } else {
                    let res = self.sync_static_caster_revision(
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
        let current_dynamic_rev = self.dynamic_opaque_instance_data_revision;
        let base_static_sig = ShadowStaticSignature {
            static_caster_revision,
            other_caster_revision: self.shadow_cache.other_caster_revision,
            static_opaque_instance_revision: self.static_opaque_instance_data_revision,
            instance_buffer_generation: self.instance_buffer_generation,
            geometry_generation: self.geometry_generation,
            material_alpha_test_generation: self.material_alpha_test_generation,
            instance_set_generation: self.instance_set_generation,
            programs_epoch,
        };
        let base_dir_key = ShadowTileKey {
            projection_bits: [[0; 4]; 4],
            static_signature: base_static_sig,
            dynamic_signature: ShadowDynamicTileSignature::EMPTY,
            target_generation: self.shadow_cache.directional_target_generation,
            target_dims: [plan.directional_w, plan.directional_h],
            cascade_count: plan.cascade_count,
            gpu_cull_active,
        };
        let base_local_key = ShadowTileKey {
            target_generation: self.shadow_cache.local_target_generation,
            target_dims: [self.shadow_size, self.shadow_size],
            cascade_count: 1,
            ..base_dir_key
        };

        // A promotion outside the tile keeps the tile. `promoted_old_aabbs` holds the promotions
        // since the last drawn frame, those of skipped frames included. Together they move the
        // caster revision by one, so the tile must be exactly one behind: an older one can still
        // show a caster that left it in a drawn frame between.
        let tile_matches = |cached: &mut CachedShadowTile,
                            candidate: &ShadowTileKey,
                            frustum: &gpu_bounds::FrustumPlanes|
         -> bool {
            if cached.key == *candidate {
                return true;
            }
            if static_promotion_only
                && !promoted_old_aabbs.is_empty()
                && cached.key.projection_bits == candidate.projection_bits
                && cached.key.dynamic_signature == candidate.dynamic_signature
                && cached.key.target_generation == candidate.target_generation
                && cached.key.target_dims == candidate.target_dims
                && cached.key.cascade_count == candidate.cascade_count
                && cached.key.gpu_cull_active == candidate.gpu_cull_active
                && cached
                    .key
                    .static_signature
                    .static_caster_revision
                    .wrapping_add(1)
                    == candidate.static_signature.static_caster_revision
                && cached.key.static_signature.other_caster_revision
                    == candidate.static_signature.other_caster_revision
                && cached.key.static_signature.static_opaque_instance_revision
                    == candidate.static_signature.static_opaque_instance_revision
                && cached.key.static_signature.instance_buffer_generation
                    == candidate.static_signature.instance_buffer_generation
                && cached.key.static_signature.geometry_generation
                    == candidate.static_signature.geometry_generation
                && cached.key.static_signature.material_alpha_test_generation
                    == candidate.static_signature.material_alpha_test_generation
                && cached.key.static_signature.instance_set_generation
                    == candidate.static_signature.instance_set_generation
                && cached.key.static_signature.programs_epoch
                    == candidate.static_signature.programs_epoch
                && promoted_old_aabbs
                    .iter()
                    .all(|&(lo, hi)| !frustum.intersects_aabb(lo, hi))
            {
                cached.key.static_signature.static_caster_revision =
                    candidate.static_signature.static_caster_revision;
                return true;
            }
            false
        };

        let static_tile_matches = |cached: &mut CachedStaticShadowTile,
                                   candidate: &StaticShadowTileKey,
                                   frustum: &gpu_bounds::FrustumPlanes|
         -> bool {
            if cached.key == *candidate {
                return true;
            }
            if static_promotion_only
                && !promoted_old_aabbs.is_empty()
                && cached.key.projection_bits == candidate.projection_bits
                && cached.key.target_generation == candidate.target_generation
                && cached.key.target_dims == candidate.target_dims
                && cached.key.cascade_count == candidate.cascade_count
                && cached.key.gpu_cull_active == candidate.gpu_cull_active
                && cached
                    .key
                    .static_signature
                    .static_caster_revision
                    .wrapping_add(1)
                    == candidate.static_signature.static_caster_revision
                && cached.key.static_signature.other_caster_revision
                    == candidate.static_signature.other_caster_revision
                && cached.key.static_signature.static_opaque_instance_revision
                    == candidate.static_signature.static_opaque_instance_revision
                && cached.key.static_signature.instance_buffer_generation
                    == candidate.static_signature.instance_buffer_generation
                && cached.key.static_signature.geometry_generation
                    == candidate.static_signature.geometry_generation
                && cached.key.static_signature.material_alpha_test_generation
                    == candidate.static_signature.material_alpha_test_generation
                && cached.key.static_signature.instance_set_generation
                    == candidate.static_signature.instance_set_generation
                && cached.key.static_signature.programs_epoch
                    == candidate.static_signature.programs_epoch
                && promoted_old_aabbs
                    .iter()
                    .all(|&(lo, hi)| !frustum.intersects_aabb(lo, hi))
            {
                cached.key.static_signature.static_caster_revision =
                    candidate.static_signature.static_caster_revision;
                return true;
            }
            false
        };

        // Resolve per-cascade and per-face cache hits BEFORE querying static BVH, uploading
        // uniforms, or dispatching shadow GPU compute culling. Clean tiles do zero static work!
        shadow_frustum_visible.clear();
        shadow_frustums.clear();
        shadow_cull_frustums.clear();

        let mut dir_hit: [Option<(u32, u32)>; 2] = [None; 2];
        let mut dir_miss: [Option<DirtyShadowTilePlan>; 2] = [None; 2];
        let mut local_hit: [Option<(u32, u32)>; local_shadows::MAX_FACES] =
            [None; local_shadows::MAX_FACES];
        let mut local_miss: [Option<DirtyShadowTilePlan>; local_shadows::MAX_FACES] =
            [None; local_shadows::MAX_FACES];

        let dyn_sig_input = DynamicTileSignatureInput {
            batches,
            instances,
            retained_instances,
            instance_world_bounds,
            camera_eye_bits,
            presentation_time_bits,
        };

        let mut dir_whole_copy_backing = false;
        let mut local_whole_copy_backing = false;

        if plan.casters {
            let active_dir = plan.cascade_count as usize;
            let static_dir_ready = cache_active
                && self.shadow_cache.static_copy_supported
                && self.shadow_cache.static_directional_initialized
                && self
                    .shadow_cache
                    .static_directional_texture
                    .as_ref()
                    .is_some_and(|(_, _, dims)| *dims == [plan.directional_w, plan.directional_h]);
            let dir_projections = [plan.light_projection, plan.light_projection_far];
            let dir_slots = [
                render_bundle::ShadowBundleSlot::DirectionalCascade0,
                render_bundle::ShadowBundleSlot::DirectionalCascade1,
            ];
            let mut dir_frustums_tmp = [gpu_bounds::FrustumPlanes::new(Mat4::IDENTITY); 2];
            let mut dir_candidates = [base_dir_key; 2];
            let mut dir_dyn_bvh = [(0u32, 0u32); 2];
            let mut dir_dyn_vis: [Vec<(usize, bool)>; 2] = [Vec::new(), Vec::new()];
            let mut dir_any_miss = false;
            let mut dir_any_dynamic = has_vat_shadow_casters;
            for c in 0..active_dir {
                let projection = dir_projections[c];
                let frustum = precomputed_frustums
                    .get(c)
                    .copied()
                    .unwrap_or_else(|| gpu_bounds::FrustumPlanes::new(projection));
                dir_frustums_tmp[c] = frustum;
                let (dyn_sig, dyn_bvh_cd, dyn_bvh_ci) =
                    self.compute_dynamic_tile_signature(&frustum, &dyn_sig_input);
                dir_dyn_bvh[c] = (dyn_bvh_cd, dyn_bvh_ci);
                if !self.shadow_cache.scratch_dynamic_visible.is_empty() {
                    dir_any_dynamic = true;
                    dir_dyn_vis[c].extend_from_slice(&self.shadow_cache.scratch_dynamic_visible);
                }
                let mut candidate = base_dir_key;
                candidate.projection_bits = mat4_to_bits(&projection.to_cols_array_2d());
                candidate.dynamic_signature = dyn_sig;
                dir_candidates[c] = candidate;
                if cache_active
                    && self.shadow_cache.directional_initialized
                    && let Some(cached) = self.shadow_cache.directional_cascades[c].as_mut()
                    && tile_matches(cached, &candidate, &frustum)
                {
                    if cached.last_dynamic_revision != current_dynamic_rev {
                        cached.last_dynamic_revision = current_dynamic_rev;
                        self.shadow_cache.static_shadow_faces_preserved = self
                            .shadow_cache
                            .static_shadow_faces_preserved
                            .saturating_add(1);
                    }
                    dir_hit[c] = Some((cached.culled_draws, cached.culled_instances));
                } else {
                    dir_any_miss = true;
                }
            }
            if dir_any_miss {
                // WebGPU requires whole-texture `copy_texture_to_texture` for `Depth32Float`.
                // Enable static depth backing across all active cascades whenever any cascade
                // has dynamic casters (or static backing is already populated for this layout).
                let want_dir_backing = cache_active
                    && self.shadow_cache.static_copy_supported
                    && (dir_any_dynamic || static_dir_ready);
                let mut dir_static_reuse = [false; 2];
                let mut dir_static_culled = [(0u32, 0u32); 2];
                let mut dir_static_work = [None; 2];
                let mut dir_static_bvh = [(0u32, 0u32); 2];
                let mut dir_any_static = false;
                for c in 0..active_dir {
                    let candidate = dir_candidates[c];
                    let frustum = dir_frustums_tmp[c];
                    let static_key = StaticShadowTileKey {
                        projection_bits: candidate.projection_bits,
                        static_signature: candidate.static_signature,
                        target_generation: candidate.target_generation,
                        target_dims: candidate.target_dims,
                        cascade_count: candidate.cascade_count,
                        gpu_cull_active: candidate.gpu_cull_active,
                    };
                    if want_dir_backing
                        && static_dir_ready
                        && let Some(cached_static) =
                            self.shadow_cache.static_directional_cascades[c].as_mut()
                        && static_tile_matches(cached_static, &static_key, &frustum)
                    {
                        dir_static_reuse[c] = true;
                        dir_static_culled[c] =
                            (cached_static.culled_draws, cached_static.culled_instances);
                        dir_any_static = true;
                        continue;
                    }
                    if dir_hit[c].is_some() && !want_dir_backing {
                        continue;
                    }
                    let (stat_bvh_cd, stat_bvh_ci) = self.scene_bvh.query_static_shadow_batches(
                        &frustum,
                        batches,
                        visible_shadow,
                    );
                    dir_static_bvh[c] = (stat_bvh_cd, stat_bvh_ci);
                    if !visible_shadow.is_empty() {
                        dir_any_static = true;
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
                            projection: dir_projections[c],
                            frustum,
                            visible_start,
                            visible_end,
                            bvh_culled_draws: stat_bvh_cd,
                            bvh_culled_instances: stat_bvh_ci,
                        });
                        shadow_cull_frustums.push(gpu_cull::ShadowCullFrustum {
                            frustum,
                            visible_start,
                            visible_end,
                        });
                        dir_static_work[c] = Some(frustum_idx);
                    }
                }
                dir_whole_copy_backing = want_dir_backing && dir_any_static;
                for c in 0..active_dir {
                    // When copying the whole static atlas to live depth, any clean cascade that
                    // also contained stationary dynamic casters must re-rasterize ONLY its dynamic
                    // casters on top of the copied static depth so they are never wiped.
                    let clean_needs_dynamic_overlay = dir_whole_copy_backing
                        && dir_hit[c].is_some()
                        && (dir_candidates[c].dynamic_signature
                            != ShadowDynamicTileSignature::EMPTY
                            || has_vat_shadow_casters);
                    if dir_hit[c].is_some() && !clean_needs_dynamic_overlay {
                        if dir_whole_copy_backing && !dir_static_reuse[c] {
                            // Bake this clean static-only cascade into the backing texture too
                            // so the full-texture copy preserves it identically!
                            let candidate = dir_candidates[c];
                            let static_key = StaticShadowTileKey {
                                projection_bits: candidate.projection_bits,
                                static_signature: candidate.static_signature,
                                target_generation: candidate.target_generation,
                                target_dims: candidate.target_dims,
                                cascade_count: candidate.cascade_count,
                                gpu_cull_active: candidate.gpu_cull_active,
                            };
                            dir_miss[c] = Some(DirtyShadowTilePlan {
                                static_work_idx: dir_static_work[c],
                                dynamic_work_idx: None,
                                key: candidate,
                                static_key,
                                static_copy_reuse: false,
                                static_bake_needed: true,
                                cached_static_culled_draws: 0,
                                cached_static_culled_instances: 0,
                                empty_bvh_culled_draws: if dir_static_work[c].is_none() {
                                    dir_static_bvh[c].0
                                } else {
                                    0
                                },
                                empty_bvh_culled_instances: if dir_static_work[c].is_none() {
                                    dir_static_bvh[c].1
                                } else {
                                    0
                                },
                            });
                            dir_hit[c] = None;
                        }
                        continue;
                    }
                    if clean_needs_dynamic_overlay {
                        dir_hit[c] = None;
                    }
                    let candidate = dir_candidates[c];
                    let frustum = dir_frustums_tmp[c];
                    let static_key = StaticShadowTileKey {
                        projection_bits: candidate.projection_bits,
                        static_signature: candidate.static_signature,
                        target_generation: candidate.target_generation,
                        target_dims: candidate.target_dims,
                        cascade_count: candidate.cascade_count,
                        gpu_cull_active: candidate.gpu_cull_active,
                    };
                    let (dyn_bvh_cd, dyn_bvh_ci) = dir_dyn_bvh[c];
                    let dynamic_work_idx = if !dir_dyn_vis[c].is_empty() {
                        if dir_dyn_vis[c].len() > 1 {
                            dir_dyn_vis[c].sort_unstable_by_key(|&(idx, _)| {
                                (!super::is_depth_only_shadow_batch(&batches[idx]), idx)
                            });
                        }
                        let visible_start = shadow_frustum_visible.len();
                        shadow_frustum_visible.extend_from_slice(&dir_dyn_vis[c]);
                        let visible_end = shadow_frustum_visible.len();
                        let frustum_idx = shadow_frustums.len();
                        shadow_frustums.push(ShadowFrustumWork {
                            slot: dir_slots[c],
                            projection: dir_projections[c],
                            frustum,
                            visible_start,
                            visible_end,
                            bvh_culled_draws: dyn_bvh_cd,
                            bvh_culled_instances: dyn_bvh_ci,
                        });
                        shadow_cull_frustums.push(gpu_cull::ShadowCullFrustum {
                            frustum,
                            visible_start,
                            visible_end,
                        });
                        Some(frustum_idx)
                    } else {
                        None
                    };
                    let static_copy_reuse = dir_whole_copy_backing && dir_static_reuse[c];
                    let static_bake_needed = dir_whole_copy_backing && !dir_static_reuse[c];
                    let static_work_idx = if static_copy_reuse {
                        None
                    } else {
                        dir_static_work[c]
                    };
                    let empty_cd = if static_work_idx.is_none() && !static_copy_reuse {
                        dir_static_bvh[c].0
                    } else {
                        0
                    }
                    .saturating_add(if dynamic_work_idx.is_none() {
                        dyn_bvh_cd
                    } else {
                        0
                    });
                    let empty_ci = if static_work_idx.is_none() && !static_copy_reuse {
                        dir_static_bvh[c].1
                    } else {
                        0
                    }
                    .saturating_add(if dynamic_work_idx.is_none() {
                        dyn_bvh_ci
                    } else {
                        0
                    });
                    dir_miss[c] = Some(DirtyShadowTilePlan {
                        static_work_idx,
                        dynamic_work_idx,
                        key: candidate,
                        static_key,
                        static_copy_reuse,
                        static_bake_needed,
                        cached_static_culled_draws: dir_static_culled[c].0,
                        cached_static_culled_instances: dir_static_culled[c].1,
                        empty_bvh_culled_draws: empty_cd,
                        empty_bvh_culled_instances: empty_ci,
                    });
                }
            }

            let faces = self.local_shadow_faces;
            if faces > 0 {
                let static_local_ready = cache_active
                    && self.shadow_cache.static_copy_supported
                    && self.shadow_cache.static_local_initialized
                    && self
                        .shadow_cache
                        .static_local_texture
                        .as_ref()
                        .is_some_and(|(_, _, size)| *size == self.shadow_size);
                let mut local_frustums_tmp =
                    [gpu_bounds::FrustumPlanes::new(Mat4::IDENTITY); local_shadows::MAX_FACES];
                let mut local_projs_tmp = [Mat4::IDENTITY; local_shadows::MAX_FACES];
                let mut local_candidates = [base_local_key; local_shadows::MAX_FACES];
                let mut local_dyn_bvh = [(0u32, 0u32); local_shadows::MAX_FACES];
                let mut local_dyn_vis: Vec<Vec<(usize, bool)>> = vec![Vec::new(); faces];
                let mut local_any_miss = false;
                let mut local_any_dynamic = false;
                for index in 0..faces {
                    let raw_proj = plan.local_plan.projections[index];
                    let projection = Mat4::from_cols_array_2d(&raw_proj);
                    local_projs_tmp[index] = projection;
                    let frustum = precomputed_frustums
                        .get(plan.cascade_count as usize + index)
                        .copied()
                        .unwrap_or_else(|| gpu_bounds::FrustumPlanes::new(projection));
                    local_frustums_tmp[index] = frustum;
                    let (dyn_sig, dyn_bvh_cd, dyn_bvh_ci) =
                        self.compute_dynamic_tile_signature(&frustum, &dyn_sig_input);
                    local_dyn_bvh[index] = (dyn_bvh_cd, dyn_bvh_ci);
                    if !self.shadow_cache.scratch_dynamic_visible.is_empty() {
                        local_any_dynamic = true;
                        local_dyn_vis[index]
                            .extend_from_slice(&self.shadow_cache.scratch_dynamic_visible);
                    }
                    let mut candidate = base_local_key;
                    candidate.projection_bits = mat4_to_bits(&raw_proj);
                    candidate.dynamic_signature = dyn_sig;
                    local_candidates[index] = candidate;
                    if cache_active
                        && self.shadow_cache.local_initialized
                        && let Some(cached) = self.shadow_cache.local_faces[index].as_mut()
                        && tile_matches(cached, &candidate, &frustum)
                    {
                        if cached.last_dynamic_revision != current_dynamic_rev {
                            cached.last_dynamic_revision = current_dynamic_rev;
                            self.shadow_cache.static_shadow_faces_preserved = self
                                .shadow_cache
                                .static_shadow_faces_preserved
                                .saturating_add(1);
                        }
                        local_hit[index] = Some((cached.culled_draws, cached.culled_instances));
                    } else {
                        local_any_miss = true;
                    }
                }
                if local_any_miss {
                    let want_local_backing = cache_active
                        && self.shadow_cache.static_copy_supported
                        && (local_any_dynamic || static_local_ready);
                    let mut local_static_reuse = [false; local_shadows::MAX_FACES];
                    let mut local_static_culled = [(0u32, 0u32); local_shadows::MAX_FACES];
                    let mut local_static_work = [None; local_shadows::MAX_FACES];
                    let mut local_static_bvh = [(0u32, 0u32); local_shadows::MAX_FACES];
                    let mut local_any_static = false;
                    for index in 0..faces {
                        let candidate = local_candidates[index];
                        let frustum = local_frustums_tmp[index];
                        let static_key = StaticShadowTileKey {
                            projection_bits: candidate.projection_bits,
                            static_signature: candidate.static_signature,
                            target_generation: candidate.target_generation,
                            target_dims: candidate.target_dims,
                            cascade_count: candidate.cascade_count,
                            gpu_cull_active: candidate.gpu_cull_active,
                        };
                        if want_local_backing
                            && static_local_ready
                            && let Some(cached_static) =
                                self.shadow_cache.static_local_faces[index].as_mut()
                            && static_tile_matches(cached_static, &static_key, &frustum)
                        {
                            local_static_reuse[index] = true;
                            local_static_culled[index] =
                                (cached_static.culled_draws, cached_static.culled_instances);
                            local_any_static = true;
                            continue;
                        }
                        if local_hit[index].is_some() && !want_local_backing {
                            continue;
                        }
                        let (stat_bvh_cd, stat_bvh_ci) = self
                            .scene_bvh
                            .query_static_shadow_batches(&frustum, batches, visible_shadow);
                        local_static_bvh[index] = (stat_bvh_cd, stat_bvh_ci);
                        if !visible_shadow.is_empty() {
                            local_any_static = true;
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
                                projection: local_projs_tmp[index],
                                frustum,
                                visible_start,
                                visible_end,
                                bvh_culled_draws: stat_bvh_cd,
                                bvh_culled_instances: stat_bvh_ci,
                            });
                            shadow_cull_frustums.push(gpu_cull::ShadowCullFrustum {
                                frustum,
                                visible_start,
                                visible_end,
                            });
                            local_static_work[index] = Some(frustum_idx);
                        }
                    }
                    local_whole_copy_backing = want_local_backing && local_any_static;
                    for index in 0..faces {
                        let clean_needs_dynamic_overlay = local_whole_copy_backing
                            && local_hit[index].is_some()
                            && local_candidates[index].dynamic_signature
                                != ShadowDynamicTileSignature::EMPTY;
                        if local_hit[index].is_some() && !clean_needs_dynamic_overlay {
                            if local_whole_copy_backing && !local_static_reuse[index] {
                                let candidate = local_candidates[index];
                                let static_key = StaticShadowTileKey {
                                    projection_bits: candidate.projection_bits,
                                    static_signature: candidate.static_signature,
                                    target_generation: candidate.target_generation,
                                    target_dims: candidate.target_dims,
                                    cascade_count: candidate.cascade_count,
                                    gpu_cull_active: candidate.gpu_cull_active,
                                };
                                local_miss[index] = Some(DirtyShadowTilePlan {
                                    static_work_idx: local_static_work[index],
                                    dynamic_work_idx: None,
                                    key: candidate,
                                    static_key,
                                    static_copy_reuse: false,
                                    static_bake_needed: true,
                                    cached_static_culled_draws: 0,
                                    cached_static_culled_instances: 0,
                                    empty_bvh_culled_draws: if local_static_work[index].is_none() {
                                        local_static_bvh[index].0
                                    } else {
                                        0
                                    },
                                    empty_bvh_culled_instances: if local_static_work[index]
                                        .is_none()
                                    {
                                        local_static_bvh[index].1
                                    } else {
                                        0
                                    },
                                });
                                local_hit[index] = None;
                            }
                            continue;
                        }
                        if clean_needs_dynamic_overlay {
                            local_hit[index] = None;
                        }
                        let candidate = local_candidates[index];
                        let frustum = local_frustums_tmp[index];
                        let static_key = StaticShadowTileKey {
                            projection_bits: candidate.projection_bits,
                            static_signature: candidate.static_signature,
                            target_generation: candidate.target_generation,
                            target_dims: candidate.target_dims,
                            cascade_count: candidate.cascade_count,
                            gpu_cull_active: candidate.gpu_cull_active,
                        };
                        let (dyn_bvh_cd, dyn_bvh_ci) = local_dyn_bvh[index];
                        let dynamic_work_idx = if !local_dyn_vis[index].is_empty() {
                            if local_dyn_vis[index].len() > 1 {
                                local_dyn_vis[index].sort_unstable_by_key(|&(idx, _)| {
                                    (!super::is_depth_only_shadow_batch(&batches[idx]), idx)
                                });
                            }
                            let visible_start = shadow_frustum_visible.len();
                            shadow_frustum_visible.extend_from_slice(&local_dyn_vis[index]);
                            let visible_end = shadow_frustum_visible.len();
                            let frustum_idx = shadow_frustums.len();
                            shadow_frustums.push(ShadowFrustumWork {
                                slot: render_bundle::ShadowBundleSlot::LocalFace(index as u8),
                                projection: local_projs_tmp[index],
                                frustum,
                                visible_start,
                                visible_end,
                                bvh_culled_draws: dyn_bvh_cd,
                                bvh_culled_instances: dyn_bvh_ci,
                            });
                            shadow_cull_frustums.push(gpu_cull::ShadowCullFrustum {
                                frustum,
                                visible_start,
                                visible_end,
                            });
                            Some(frustum_idx)
                        } else {
                            None
                        };
                        let static_copy_reuse =
                            local_whole_copy_backing && local_static_reuse[index];
                        let static_bake_needed =
                            local_whole_copy_backing && !local_static_reuse[index];
                        let static_work_idx = if static_copy_reuse {
                            None
                        } else {
                            local_static_work[index]
                        };
                        let empty_cd = if static_work_idx.is_none() && !static_copy_reuse {
                            local_static_bvh[index].0
                        } else {
                            0
                        }
                        .saturating_add(if dynamic_work_idx.is_none() {
                            dyn_bvh_cd
                        } else {
                            0
                        });
                        let empty_ci = if static_work_idx.is_none() && !static_copy_reuse {
                            local_static_bvh[index].1
                        } else {
                            0
                        }
                        .saturating_add(if dynamic_work_idx.is_none() {
                            dyn_bvh_ci
                        } else {
                            0
                        });
                        local_miss[index] = Some(DirtyShadowTilePlan {
                            static_work_idx,
                            dynamic_work_idx,
                            key: candidate,
                            static_key,
                            static_copy_reuse,
                            static_bake_needed,
                            cached_static_culled_draws: local_static_culled[index].0,
                            cached_static_culled_instances: local_static_culled[index].1,
                            empty_bvh_culled_draws: empty_cd,
                            empty_bvh_culled_instances: empty_ci,
                        });
                    }
                }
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
                dirty_aabb_slots,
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
                let tile = plan.directional_size as f32;
                let baking_count = dir_miss[..active]
                    .iter()
                    .filter(|m| m.is_some_and(|p| p.static_bake_needed))
                    .count();
                let mut baked_static_culled = [(0u32, 0u32); 2];

                // Step A: Lazily bake static-only shadow depth into `static_directional_texture`
                // for cascades where static and dynamic casters coexist.
                if baking_count > 0 {
                    let target_dims = [plan.directional_w, plan.directional_h];
                    let needs_alloc = self
                        .shadow_cache
                        .static_directional_texture
                        .as_ref()
                        .is_none_or(|(_, _, dims)| *dims != target_dims);
                    if needs_alloc {
                        let (tex, view) = shadow_depth_texture_and_view(
                            &self.device,
                            plan.directional_w,
                            plan.directional_h,
                            false,
                            true,
                            "Static directional shadow backing",
                        );
                        self.shadow_cache.static_directional_texture =
                            Some((tex, view, target_dims));
                        self.shadow_cache.static_directional_initialized = false;
                        self.shadow_cache.static_directional_cascades = [None; 2];
                    }
                    let static_view = self
                        .shadow_cache
                        .static_directional_texture
                        .as_ref()
                        .expect("static directional backing allocated")
                        .1
                        .clone();
                    let bake_full_clear =
                        !self.shadow_cache.static_directional_initialized || baking_count == active;
                    let encoder = open_encoder.get_or_insert_with(|| {
                        self.device
                            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                label: Some("Scene frame"),
                            })
                    });
                    let mut bake_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("Static directional shadow depth bake"),
                        color_attachments: &[],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &static_view,
                            depth_ops: Some(wgpu::Operations {
                                load: if bake_full_clear {
                                    wgpu::LoadOp::Clear(1.)
                                } else {
                                    wgpu::LoadOp::Load
                                },
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        ..Default::default()
                    });
                    for (c, maybe_plan) in dir_miss[..active].iter().enumerate() {
                        let Some(dirty_plan) = maybe_plan else {
                            continue;
                        };
                        if !dirty_plan.static_bake_needed {
                            continue;
                        }
                        if plan.cascade_count == 2 {
                            let x_u = (c as u32) * plan.directional_size;
                            bake_pass.set_viewport(x_u as f32, 0., tile, tile, 0., 1.);
                            bake_pass.set_scissor_rect(
                                x_u,
                                0,
                                plan.directional_size,
                                plan.directional_size,
                            );
                        }
                        if !bake_full_clear {
                            bake_pass.set_pipeline(&self.shadow_clear_pipeline);
                            bake_pass.draw(0..3, 0..1);
                        }
                        let mut stat_cd = 0u32;
                        let mut stat_ci = 0u32;
                        if let Some(frustum_idx) = dirty_plan.static_work_idx {
                            let (sub_cd, sub_ci) = self.draw_shadow_frustum_with_bundle(
                                &mut bake_pass,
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
                            stat_cd = stat_cd.saturating_add(sub_cd);
                            stat_ci = stat_ci.saturating_add(sub_ci);
                        }
                        baked_static_culled[c] = (stat_cd, stat_ci);
                        self.shadow_cache.static_directional_cascades[c] =
                            Some(CachedStaticShadowTile {
                                key: dirty_plan.static_key,
                                culled_draws: stat_cd,
                                culled_instances: stat_ci,
                            });
                        self.shadow_cache.static_shadow_bakes =
                            self.shadow_cache.static_shadow_bakes.saturating_add(1);
                    }
                    drop(bake_pass);
                    self.shadow_cache.static_directional_initialized = true;
                }

                // Step B: Whole-texture DMA copy (~0.08 ms) from backed static shadow depth
                // into live directional shadow depth (WebGPU requires full-subresource copy for Depth32Float).
                let any_static_copied = dir_whole_copy_backing;
                if any_static_copied {
                    let encoder = open_encoder.get_or_insert_with(|| {
                        self.device
                            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                label: Some("Scene frame"),
                            })
                    });
                    let static_tex = &self
                        .shadow_cache
                        .static_directional_texture
                        .as_ref()
                        .expect("static directional backing exists for copy")
                        .0;
                    encoder.copy_texture_to_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: static_tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::TexelCopyTextureInfo {
                            texture: &self.shadow_depth_texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::Extent3d {
                            width: plan.directional_w,
                            height: plan.directional_h,
                            depth_or_array_layers: 1,
                        },
                    );
                    for maybe_plan in &dir_miss[..active] {
                        if maybe_plan.is_some_and(|p| p.static_copy_reuse) {
                            self.shadow_cache.static_shadow_copy_reuses = self
                                .shadow_cache
                                .static_shadow_copy_reuses
                                .saturating_add(1);
                        }
                    }
                }

                // Step C: Live directional shadow pass — rasterize ONLY dynamic casters on
                // static-backed cascades (`LoadOp::Load`), or full static+dynamic otherwise.
                let needs_live_pass = dir_miss[..active].iter().any(|m| {
                    m.is_some_and(|p| {
                        (!p.static_copy_reuse && !p.static_bake_needed)
                            || p.dynamic_work_idx.is_some()
                            || has_vat_shadow_casters
                    })
                });
                let full_clear = !any_static_copied
                    && (!self.shadow_cache.directional_initialized || clean_cascades == 0);
                let mut culled_draws = 0u32;
                let mut culled_instances = 0u32;
                if needs_live_pass {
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
                        if let Some(dirty_plan) = dir_miss[c] {
                            let used_static_backing =
                                dirty_plan.static_copy_reuse || dirty_plan.static_bake_needed;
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
                            if !full_clear && !used_static_backing {
                                pass.set_pipeline(&self.shadow_clear_pipeline);
                                pass.draw(0..3, 0..1);
                            }
                            let (base_stat_cd, base_stat_ci) = if dirty_plan.static_copy_reuse {
                                (
                                    dirty_plan.cached_static_culled_draws,
                                    dirty_plan.cached_static_culled_instances,
                                )
                            } else if dirty_plan.static_bake_needed {
                                baked_static_culled[c]
                            } else {
                                (0, 0)
                            };
                            let mut cd = dirty_plan
                                .empty_bvh_culled_draws
                                .saturating_add(base_stat_cd);
                            let mut ci = dirty_plan
                                .empty_bvh_culled_instances
                                .saturating_add(base_stat_ci);
                            let draw_frustums = if used_static_backing {
                                [None, dirty_plan.dynamic_work_idx]
                            } else {
                                [dirty_plan.static_work_idx, dirty_plan.dynamic_work_idx]
                            };
                            for frustum_idx in draw_frustums.into_iter().flatten() {
                                let (sub_cd, sub_ci) = self.draw_shadow_frustum_with_bundle(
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
                                cd = cd.saturating_add(sub_cd);
                                ci = ci.saturating_add(sub_ci);
                            }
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
                                self.shadow_cache.directional_cascades[c] =
                                    Some(CachedShadowTile {
                                        key: dirty_plan.key,
                                        culled_draws: cd,
                                        culled_instances: ci,
                                        last_dynamic_revision: current_dynamic_rev,
                                    });
                            }
                            self.shadow_cache.directional_cascades_rendered = self
                                .shadow_cache
                                .directional_cascades_rendered
                                .saturating_add(1);
                        }
                    }
                    drop(pass);
                } else {
                    for c in 0..active {
                        if let Some((cd, ci)) = dir_hit[c] {
                            culled_draws = culled_draws.saturating_add(cd);
                            culled_instances = culled_instances.saturating_add(ci);
                            self.shadow_cache.directional_cascades_skipped_cached = self
                                .shadow_cache
                                .directional_cascades_skipped_cached
                                .saturating_add(1);
                        } else if let Some(dirty_plan) = dir_miss[c] {
                            let cd = dirty_plan
                                .empty_bvh_culled_draws
                                .saturating_add(dirty_plan.cached_static_culled_draws);
                            let ci = dirty_plan
                                .empty_bvh_culled_instances
                                .saturating_add(dirty_plan.cached_static_culled_instances);
                            culled_draws = culled_draws.saturating_add(cd);
                            culled_instances = culled_instances.saturating_add(ci);
                            if cache_active {
                                self.shadow_cache.directional_cascades[c] =
                                    Some(CachedShadowTile {
                                        key: dirty_plan.key,
                                        culled_draws: cd,
                                        culled_instances: ci,
                                        last_dynamic_revision: current_dynamic_rev,
                                    });
                            }
                            self.shadow_cache.directional_cascades_rendered = self
                                .shadow_cache
                                .directional_cascades_rendered
                                .saturating_add(1);
                        }
                    }
                }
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
                    let tile_u = self.shadow_size / local_shadows::ATLAS_COLUMNS;
                    let size = tile_u as f32;
                    let baking_faces = local_miss[..faces]
                        .iter()
                        .filter(|m| m.is_some_and(|p| p.static_bake_needed))
                        .count();
                    let mut baked_local_static_culled = [(0u32, 0u32); local_shadows::MAX_FACES];

                    // Step A: Lazily bake static-only local face shadow depth into `static_local_texture`.
                    if baking_faces > 0 {
                        let needs_alloc = self
                            .shadow_cache
                            .static_local_texture
                            .as_ref()
                            .is_none_or(|(_, _, s)| *s != self.shadow_size);
                        if needs_alloc {
                            let (tex, view) = shadow_depth_texture_and_view(
                                &self.device,
                                self.shadow_size,
                                self.shadow_size,
                                false,
                                true,
                                "Static local shadow atlas backing",
                            );
                            self.shadow_cache.static_local_texture =
                                Some((tex, view, self.shadow_size));
                            self.shadow_cache.static_local_initialized = false;
                            self.shadow_cache.static_local_faces = [None; local_shadows::MAX_FACES];
                        }
                        let static_view = self
                            .shadow_cache
                            .static_local_texture
                            .as_ref()
                            .expect("static local atlas backing allocated")
                            .1
                            .clone();
                        let bake_full_clear =
                            !self.shadow_cache.static_local_initialized || baking_faces == faces;
                        let encoder = open_encoder.get_or_insert_with(|| {
                            self.device
                                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                    label: Some("Scene frame"),
                                })
                        });
                        let mut bake_pass =
                            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                label: Some("Static local shadow atlas depth bake"),
                                color_attachments: &[],
                                depth_stencil_attachment: Some(
                                    wgpu::RenderPassDepthStencilAttachment {
                                        view: &static_view,
                                        depth_ops: Some(wgpu::Operations {
                                            load: if bake_full_clear {
                                                wgpu::LoadOp::Clear(1.)
                                            } else {
                                                wgpu::LoadOp::Load
                                            },
                                            store: wgpu::StoreOp::Store,
                                        }),
                                        stencil_ops: None,
                                    },
                                ),
                                timestamp_writes: None,
                                ..Default::default()
                            });
                        for (index, maybe_plan) in local_miss[..faces].iter().enumerate() {
                            let Some(dirty_plan) = maybe_plan else {
                                continue;
                            };
                            if !dirty_plan.static_bake_needed {
                                continue;
                            }
                            let tile_x = (index as u32 % local_shadows::ATLAS_COLUMNS) * tile_u;
                            let tile_y = (index as u32 / local_shadows::ATLAS_COLUMNS) * tile_u;
                            bake_pass.set_viewport(
                                tile_x as f32,
                                tile_y as f32,
                                size,
                                size,
                                0.,
                                1.,
                            );
                            bake_pass.set_scissor_rect(tile_x, tile_y, tile_u, tile_u);
                            if !bake_full_clear {
                                bake_pass.set_pipeline(&self.shadow_clear_pipeline);
                                bake_pass.draw(0..3, 0..1);
                            }
                            let mut stat_cd = 0u32;
                            let mut stat_ci = 0u32;
                            if let Some(frustum_idx) = dirty_plan.static_work_idx {
                                let (sub_cd, sub_ci) = self.draw_shadow_frustum_with_bundle(
                                    &mut bake_pass,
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
                                stat_cd = stat_cd.saturating_add(sub_cd);
                                stat_ci = stat_ci.saturating_add(sub_ci);
                            }
                            baked_local_static_culled[index] = (stat_cd, stat_ci);
                            self.shadow_cache.static_local_faces[index] =
                                Some(CachedStaticShadowTile {
                                    key: dirty_plan.static_key,
                                    culled_draws: stat_cd,
                                    culled_instances: stat_ci,
                                });
                            self.shadow_cache.static_shadow_bakes =
                                self.shadow_cache.static_shadow_bakes.saturating_add(1);
                        }
                        drop(bake_pass);
                        self.shadow_cache.static_local_initialized = true;
                    }

                    // Step B: Whole-atlas DMA copy from backed static local shadow atlas into live atlas.
                    let any_local_static_copied = local_whole_copy_backing;
                    if any_local_static_copied {
                        let encoder = open_encoder.get_or_insert_with(|| {
                            self.device
                                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                    label: Some("Scene frame"),
                                })
                        });
                        let static_tex = &self
                            .shadow_cache
                            .static_local_texture
                            .as_ref()
                            .expect("static local atlas backing exists for copy")
                            .0;
                        encoder.copy_texture_to_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: static_tex,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::TexelCopyTextureInfo {
                                texture: &self.local_shadow_depth_texture,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::Extent3d {
                                width: self.shadow_size,
                                height: self.shadow_size,
                                depth_or_array_layers: 1,
                            },
                        );
                        for maybe_plan in &local_miss[..faces] {
                            if maybe_plan.is_some_and(|p| p.static_copy_reuse) {
                                self.shadow_cache.static_shadow_copy_reuses = self
                                    .shadow_cache
                                    .static_shadow_copy_reuses
                                    .saturating_add(1);
                            }
                        }
                    }

                    // Step C: Live local shadow atlas pass — dynamic-only on static-backed faces.
                    let needs_local_live_pass = local_miss[..faces].iter().any(|m| {
                        m.is_some_and(|p| {
                            (!p.static_copy_reuse && !p.static_bake_needed)
                                || p.dynamic_work_idx.is_some()
                        })
                    });
                    let full_clear = !any_local_static_copied
                        && (!self.shadow_cache.local_initialized || clean_faces == 0);
                    let mut local_culled_draws = 0u32;
                    let mut local_culled_instances = 0u32;
                    if needs_local_live_pass {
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
                            depth_stencil_attachment: Some(
                                wgpu::RenderPassDepthStencilAttachment {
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
                                },
                            ),
                            timestamp_writes,
                            ..Default::default()
                        });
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
                            if let Some(dirty_plan) = local_miss[index] {
                                let used_static_backing =
                                    dirty_plan.static_copy_reuse || dirty_plan.static_bake_needed;
                                let tile_x = (index as u32 % local_shadows::ATLAS_COLUMNS) * tile_u;
                                let tile_y = (index as u32 / local_shadows::ATLAS_COLUMNS) * tile_u;
                                pass.set_viewport(tile_x as f32, tile_y as f32, size, size, 0., 1.);
                                pass.set_scissor_rect(tile_x, tile_y, tile_u, tile_u);
                                if !full_clear && !used_static_backing {
                                    pass.set_pipeline(&self.shadow_clear_pipeline);
                                    pass.draw(0..3, 0..1);
                                }
                                let (base_stat_cd, base_stat_ci) = if dirty_plan.static_copy_reuse {
                                    (
                                        dirty_plan.cached_static_culled_draws,
                                        dirty_plan.cached_static_culled_instances,
                                    )
                                } else if dirty_plan.static_bake_needed {
                                    baked_local_static_culled[index]
                                } else {
                                    (0, 0)
                                };
                                let mut cd = dirty_plan
                                    .empty_bvh_culled_draws
                                    .saturating_add(base_stat_cd);
                                let mut ci = dirty_plan
                                    .empty_bvh_culled_instances
                                    .saturating_add(base_stat_ci);
                                let draw_frustums = if used_static_backing {
                                    [None, dirty_plan.dynamic_work_idx]
                                } else {
                                    [dirty_plan.static_work_idx, dirty_plan.dynamic_work_idx]
                                };
                                for frustum_idx in draw_frustums.into_iter().flatten() {
                                    let (sub_cd, sub_ci) = self.draw_shadow_frustum_with_bundle(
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
                                    cd = cd.saturating_add(sub_cd);
                                    ci = ci.saturating_add(sub_ci);
                                }
                                local_culled_draws = local_culled_draws.saturating_add(cd);
                                local_culled_instances = local_culled_instances.saturating_add(ci);
                                if cache_active {
                                    self.shadow_cache.local_faces[index] = Some(CachedShadowTile {
                                        key: dirty_plan.key,
                                        culled_draws: cd,
                                        culled_instances: ci,
                                        last_dynamic_revision: current_dynamic_rev,
                                    });
                                }
                                self.shadow_cache.local_shadow_faces_rendered = self
                                    .shadow_cache
                                    .local_shadow_faces_rendered
                                    .saturating_add(1);
                            }
                        }
                        drop(pass);
                    } else {
                        for index in 0..faces {
                            if let Some((cd, ci)) = local_hit[index] {
                                local_culled_draws = local_culled_draws.saturating_add(cd);
                                local_culled_instances = local_culled_instances.saturating_add(ci);
                                self.shadow_cache.local_shadow_faces_skipped_cached = self
                                    .shadow_cache
                                    .local_shadow_faces_skipped_cached
                                    .saturating_add(1);
                            } else if let Some(dirty_plan) = local_miss[index] {
                                let cd = dirty_plan
                                    .empty_bvh_culled_draws
                                    .saturating_add(dirty_plan.cached_static_culled_draws);
                                let ci = dirty_plan
                                    .empty_bvh_culled_instances
                                    .saturating_add(dirty_plan.cached_static_culled_instances);
                                local_culled_draws = local_culled_draws.saturating_add(cd);
                                local_culled_instances = local_culled_instances.saturating_add(ci);
                                if cache_active {
                                    self.shadow_cache.local_faces[index] = Some(CachedShadowTile {
                                        key: dirty_plan.key,
                                        culled_draws: cd,
                                        culled_instances: ci,
                                        last_dynamic_revision: current_dynamic_rev,
                                    });
                                }
                                self.shadow_cache.local_shadow_faces_rendered = self
                                    .shadow_cache
                                    .local_shadow_faces_rendered
                                    .saturating_add(1);
                            }
                        }
                    }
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
