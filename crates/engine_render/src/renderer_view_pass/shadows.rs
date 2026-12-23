//! Per-view lighting/camera uniform upload and directional/local shadow passes.
use super::super::*;

pub(super) struct ShadowPlan {
    pub(super) uniforms: Uniforms,
    pub(super) local_plan: local_shadows::Plan,
    pub(super) cascade_count: u32,
    pub(super) directional_size: u32,
    pub(super) casters: bool,
    pub(super) light_projection: Mat4,
    pub(super) light_projection_far: Mat4,
}

impl SceneRenderer {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_lighting_and_uniforms(
        &mut self,
        entities: &[RenderEntity],
        mesh_particles: &[RenderEntity],
        batches: &[Batch],
        exclude_view_textures: bool,
        presence: EntityPresence,
        lighting2d_active: bool,
        lighting2d_scratch: Option<&lighting2d::Uniforms>,
    ) -> Result<ShadowPlan, RenderError> {
        let (lights, light_count, local_plan) = if presence.light {
            let entities_ptr = entities.as_ptr() as usize;
            let entities_len = entities.len();
            if let Some(cached) = &self.frame_lights
                && cached.entities_ptr == entities_ptr
                && cached.entities_len == entities_len
            {
                (cached.lights, cached.light_count, cached.local_plan.clone())
            } else {
                let (mut lights, light_count) = lighting::extract(entities).map_err(error)?;
                let local_plan = if light_count > 0 {
                    local_shadows::plan(entities, &mut lights).map_err(error)?
                } else {
                    local_shadows::Plan {
                        projections: [Mat4::IDENTITY.to_cols_array_2d(); local_shadows::MAX_FACES],
                        faces: 0,
                    }
                };
                self.frame_lights = Some(FrameLightsCache {
                    entities_ptr,
                    entities_len,
                    lights,
                    light_count,
                    local_plan: local_plan.clone(),
                });
                (lights, light_count, local_plan)
            }
        } else {
            (
                [lighting::LightUniform::default(); lighting::MAX_LIGHTS],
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
        let casters = batches
            .iter()
            .any(|batch| !batch.blended && batch.casts_shadow);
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
            let (min, max) = self.scene_bounds_iter(
                entities
                    .iter()
                    .filter(|e| !(exclude_view_textures && e.view_texture.is_some()))
                    .chain(mesh_particles),
            );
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
                light_count as f32,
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
                0.0,
            ],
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
        if lighting2d_active {
            let lighting2d = lighting2d_scratch.expect("active lighting2d scratch");
            let unchanged = self
                .lighting2d_uploaded
                .as_deref()
                .is_some_and(|prev| bytemuck::bytes_of(prev) == bytemuck::bytes_of(lighting2d));
            if !unchanged {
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
            cascade_count,
            directional_size,
            casters,
            light_projection,
            light_projection_far,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode_shadow_passes(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        entities: &[RenderEntity],
        exclude_view_textures: bool,
        presence: EntityPresence,
        plan: &ShadowPlan,
        batches: &[Batch],
        instances: &[Instance],
        instance_world_bounds: &[(Vec3, Vec3)],
        visible_shadow: &mut Vec<(usize, bool)>,
        visible_instances: &mut Vec<u32>,
    ) {
        if self.shadows && plan.casters && plan.cascade_count == 2 {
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
            // Shadow vertex/fragment shaders read only `light_projection` and `lights_info.z`
            // (presentation_time). Excluding view-dependent camera matrices lets static far
            // cascade uniforms skip redundant GPU uploads across multi-view frames.
            let mut far_uniforms = Uniforms::zeroed();
            far_uniforms.light_projection = plan.light_projection_far.to_cols_array_2d();
            far_uniforms.lights_info[2] = plan.uniforms.lights_info[2];
            let far_unchanged = self
                .far_shadow_uniforms_uploaded
                .as_deref()
                .is_some_and(|prev| bytemuck::bytes_of(prev) == bytemuck::bytes_of(&far_uniforms));
            if !far_unchanged {
                self.queue
                    .write_buffer(far_buffer, 0, bytemuck::bytes_of(&far_uniforms));
                if let Some(cached) = self.far_shadow_uniforms_uploaded.as_deref_mut() {
                    *cached = far_uniforms;
                } else {
                    self.far_shadow_uniforms_uploaded = Some(Box::new(far_uniforms));
                }
            }
        }
        self.shadow_culled_draws = 0;
        self.shadow_culled_instances = 0;
        if self.shadows && (plan.casters || self.shadow_depth_dirty) {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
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
                ..Default::default()
            });
            if plan.casters {
                let mut state = BatchPassState::default();
                let mut culled_draws = 0u32;
                let mut culled_instances = 0u32;
                if plan.cascade_count == 2 {
                    let tile = plan.directional_size as f32;
                    // Cascade 0 (near high-density) in left atlas half.
                    pass.set_viewport(0., 0., tile, tile, 0., 1.);
                    pass.set_scissor_rect(0, 0, plan.directional_size, plan.directional_size);
                    pass.set_bind_group(0, &self.camera_group, &[]);
                    let (cd0, ci0) = self.draw_shadow_frustum_batches(
                        &mut pass,
                        batches,
                        instances,
                        instance_world_bounds,
                        plan.light_projection,
                        &mut state,
                        visible_shadow,
                        visible_instances,
                    );
                    culled_draws = culled_draws.saturating_add(cd0);
                    culled_instances = culled_instances.saturating_add(ci0);
                    // Cascade 1 (far full-range) in right atlas half.
                    if let Some((_, far_group)) = &self.far_shadow_uniforms {
                        pass.set_viewport(tile, 0., tile, tile, 0., 1.);
                        pass.set_scissor_rect(
                            plan.directional_size,
                            0,
                            plan.directional_size,
                            plan.directional_size,
                        );
                        pass.set_bind_group(0, far_group, &[]);
                        let (cd1, ci1) = self.draw_shadow_frustum_batches(
                            &mut pass,
                            batches,
                            instances,
                            instance_world_bounds,
                            plan.light_projection_far,
                            &mut state,
                            visible_shadow,
                            visible_instances,
                        );
                        culled_draws = culled_draws.saturating_add(cd1);
                        culled_instances = culled_instances.saturating_add(ci1);
                    }
                } else {
                    pass.set_bind_group(0, &self.camera_group, &[]);
                    let (cd, ci) = self.draw_shadow_frustum_batches(
                        &mut pass,
                        batches,
                        instances,
                        instance_world_bounds,
                        plan.light_projection,
                        &mut state,
                        visible_shadow,
                        visible_instances,
                    );
                    culled_draws = cd;
                    culled_instances = ci;
                }
                self.shadow_culled_draws = culled_draws;
                self.shadow_culled_instances = culled_instances;
                self.shadow_depth_dirty = true;
            } else {
                self.shadow_depth_dirty = false;
            }
        }
        self.local_shadow_culled_draws = 0;
        self.local_shadow_culled_instances = 0;
        if self.shadows
            && self.local_shadow_faces > 0
            && (plan.casters || self.local_shadow_depth_dirty)
        {
            let local_proj_bits: [[[u32; 4]; 4]; local_shadows::MAX_FACES] = plan
                .local_plan
                .projections
                .map(|m| m.map(|c| c.map(f32::to_bits)));
            if plan.casters
                && !presence.mesh_lod
                && let Some(prev) = &self.frame_local_shadow
                && prev.entities_ptr == entities.as_ptr() as usize
                && prev.entities_len == entities.len()
                && prev.exclude_view_textures == exclude_view_textures
                && prev.faces == self.local_shadow_faces
                && prev.projections == local_proj_bits
                && prev.presentation_time_bits == self.presentation_time.to_bits()
            {
                self.local_shadow_culled_draws = prev.culled_draws;
                self.local_shadow_culled_instances = prev.culled_instances;
                return;
            }
            if plan.casters {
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
                    let mut face_uniforms = Uniforms::zeroed();
                    face_uniforms.light_projection = *projection;
                    face_uniforms.lights_info[2] = plan.uniforms.lights_info[2];
                    let face_unchanged = self.local_shadow_uniforms_uploaded[index]
                        .as_deref()
                        .is_some_and(|prev| {
                            bytemuck::bytes_of(prev) == bytemuck::bytes_of(&face_uniforms)
                        });
                    if !face_unchanged {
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
                    }
                }
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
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
                ..Default::default()
            });
            if plan.casters {
                let mut state = BatchPassState::default();
                let mut local_culled_draws = 0u32;
                let mut local_culled_instances = 0u32;
                let tile_u = self.shadow_size / local_shadows::ATLAS_COLUMNS;
                let size = tile_u as f32;
                for (index, (_, group)) in self
                    .local_shadow_uniforms
                    .iter()
                    .take(self.local_shadow_faces)
                    .enumerate()
                {
                    let tile_x = (index as u32 % local_shadows::ATLAS_COLUMNS) * tile_u;
                    let tile_y = (index as u32 / local_shadows::ATLAS_COLUMNS) * tile_u;
                    pass.set_viewport(tile_x as f32, tile_y as f32, size, size, 0., 1.);
                    pass.set_scissor_rect(tile_x, tile_y, tile_u, tile_u);
                    pass.set_bind_group(0, group, &[]);
                    let face_projection =
                        Mat4::from_cols_array_2d(&plan.local_plan.projections[index]);
                    let (cd, ci) = self.draw_shadow_frustum_batches(
                        &mut pass,
                        batches,
                        instances,
                        instance_world_bounds,
                        face_projection,
                        &mut state,
                        visible_shadow,
                        visible_instances,
                    );
                    local_culled_draws = local_culled_draws.saturating_add(cd);
                    local_culled_instances = local_culled_instances.saturating_add(ci);
                }
                self.local_shadow_culled_draws = local_culled_draws;
                self.local_shadow_culled_instances = local_culled_instances;
                self.local_shadow_depth_dirty = true;
                if !presence.mesh_lod {
                    self.frame_local_shadow = Some(FrameLocalShadowKey {
                        entities_ptr: entities.as_ptr() as usize,
                        entities_len: entities.len(),
                        exclude_view_textures,
                        faces: self.local_shadow_faces,
                        projections: local_proj_bits,
                        presentation_time_bits: self.presentation_time.to_bits(),
                        culled_draws: local_culled_draws,
                        culled_instances: local_culled_instances,
                    });
                }
            } else {
                self.local_shadow_depth_dirty = false;
                self.frame_local_shadow = None;
            }
        }
    }
}
