//! Per-view opaque prepass, lit scene, OIT/transparent, post-process, and overlay passes.
use super::super::*;
use super::batches::{CameraOpaquePass, OpaquePassContext};

pub(super) struct PrepassContext<'a> {
    pub(super) target: &'a post::Target,
    /// True only when soft depth or 1x depth resolve is needed AND the hardware depth-pack blit
    /// is unavailable (WebGL2 fallback or explicit test override).
    pub(super) needs_soft_depth_geometry_pass: bool,
    pub(super) batches: &'a [Batch],
    pub(super) visible_opaque: &'a [(usize, bool)],
    pub(super) instances: &'a [Instance],
    pub(super) instance_world_bounds: &'a [(Vec3, Vec3)],
    pub(super) camera_frustum: Option<&'a gpu_bounds::FrustumPlanes>,
    pub(super) cutout_batches: &'a [sprites::QuadBatch<'a>],
    pub(super) has_debug_lines: bool,
}

#[inline]
pub(super) fn needs_soft_depth_for_post(
    settings: &engine_model::PostProcessSettings,
    target: &post::Target,
) -> bool {
    (settings.ssao.enabled && settings.ssao.intensity > 0.)
        || (settings.dof.enabled && settings.dof.max_blur > 0.)
        || (settings.contact_shadows.enabled && settings.contact_shadows.intensity > 0.)
        || target.effects.is_some()
}

pub(super) fn needs_soft_depth_for_transparent(
    trail_needs_soft_depth: bool,
    particle_instances: &[engine_features::ParticleRenderInstance],
    gpu_visible: &[&str],
    entities: &[RenderEntity],
) -> bool {
    trail_needs_soft_depth
        || gpu_particles::world_particles_need_soft_depth()
        || particle_instances.iter().any(|p| p.soft_distance > 0.)
        || (!gpu_visible.is_empty()
            && entities.iter().any(|e| {
                gpu_visible.binary_search(&e.id.as_str()).is_ok()
                    && e.gpu_particle_emitter.as_ref().is_some_and(|source| {
                        source.soft_distance > 0.
                            && e.gpu_particle_state
                                .as_ref()
                                .and_then(|s| s.stream.as_ref())
                                .map_or(source.count, |s| s.live_count())
                                > 0
                    })
            }))
}

pub(super) struct LitSceneContext<'a> {
    pub(super) target: &'a post::Target,
    pub(super) grid_count: u32,
    pub(super) batches: &'a [Batch],
    pub(super) visible_opaque: &'a [(usize, bool)],
    pub(super) instances: &'a [Instance],
    pub(super) instance_world_bounds: &'a [(Vec3, Vec3)],
    pub(super) camera_frustum: Option<&'a gpu_bounds::FrustumPlanes>,
    pub(super) cutout_batches: &'a [sprites::QuadBatch<'a>],
    pub(super) cutout_materials: &'a [usize],
    pub(super) sprite_materials: &'a [MaterialKey],
    pub(super) sprite_material_slots: &'a [usize],
    pub(super) has_debug_lines: bool,
}

pub(super) struct TransparentPassContext<'a> {
    pub(super) target: &'a post::Target,
    pub(super) entities: &'a [RenderEntity],
    pub(super) gpu_visible: &'a [&'a str],
    pub(super) batches: &'a [Batch],
    pub(super) instance_world_bounds: &'a [(Vec3, Vec3)],
    pub(super) camera_frustum: Option<&'a gpu_bounds::FrustumPlanes>,
    pub(super) transparent_draws: &'a [TransparentDraw<'a>],
    pub(super) transparent_materials: &'a [Option<usize>],
    pub(super) sprite_materials: &'a [MaterialKey],
    pub(super) sprite_material_slots: &'a [usize],
    pub(super) weighted: bool,
}

#[derive(Clone, Copy)]
pub(super) struct OverlayLineCounts {
    pub(super) grid_count: u32,
    pub(super) editor_count: u32,
    pub(super) debug_depth_end: u32,
    pub(super) total_lines: u32,
}

fn srgb_clear_channel(value: f64) -> f64 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

impl SceneRenderer {
    #[inline]
    pub(super) fn soft_depth_blit_active(&self, target: &post::Target) -> bool {
        #[cfg(test)]
        if self.force_soft_depth_geometry_pass {
            return false;
        }
        target.outline.is_none()
            && self.post_passes.depth_pack.is_some()
            && target.depth_pack_bind_group.is_some()
    }

    pub(super) fn encode_depth_to_soft_depth_blit(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &post::Target,
        resolve_depth_1x: bool,
    ) {
        let Some(depth_pack) = self.post_passes.depth_pack.as_ref() else {
            return;
        };
        let timestamp_writes = self
            .gpu_profiler
            .begin_pass(crate::gpu_profiler::PassCategory::Opaque);
        depth_pack.encode(encoder, target, resolve_depth_1x, timestamp_writes);
        self.soft_depth_blit_passes = self.soft_depth_blit_passes.saturating_add(1);
    }

    pub(super) fn encode_opaque_prepass(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        ctx: &PrepassContext<'_>,
        visible_instances: &mut Vec<u32>,
        bundle_ops: &mut Vec<render_bundle::BundleDrawOp>,
        bundle_op_batches: &mut Vec<usize>,
    ) {
        if let Some(outlines) = &ctx.target.outline {
            let timestamp_writes = self
                .gpu_profiler
                .begin_pass(crate::gpu_profiler::PassCategory::Opaque);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Opaque outline packed-depth and identity prepass"),
                color_attachments: &[
                    Some(wgpu::RenderPassColorAttachment {
                        view: &ctx.target.soft_depth,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                            store: wgpu::StoreOp::Store,
                        },
                    }),
                    Some(wgpu::RenderPassColorAttachment {
                        view: &outlines.ids,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    }),
                    // Crease lines: the facing normal, cleared to the +z octahedral centre.
                    outlines
                        .normals
                        .as_ref()
                        .map(|view| wgpu::RenderPassColorAttachment {
                            view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        }),
                ][..if outlines.normals.is_some() { 3 } else { 2 }],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &ctx.target.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes,
                ..Default::default()
            });
            self.set_world_viewport(&mut pass, ctx.target.size);
            let _ = self.draw_camera_opaque_batches(
                &mut pass,
                &OpaquePassContext {
                    batches: ctx.batches,
                    visible: ctx.visible_opaque,
                    instances: ctx.instances,
                    instance_world_bounds: ctx.instance_world_bounds,
                    frustum: ctx.camera_frustum,
                    mode: CameraOpaquePass::Outline {
                        normals: outlines.normals.is_some(),
                    },
                    sample_count: 1,
                    has_debug_lines: ctx.has_debug_lines,
                },
                visible_instances,
                bundle_ops,
                bundle_op_batches,
            );
            self.draw_cutout_prepass(&mut pass, ctx.cutout_batches, outlines.normals.is_some());
            self.outline_pass_count += 1;
        } else if ctx.needs_soft_depth_geometry_pass {
            // WebGL2 fallback: reuse opaque geometry, mask/program discard, skin and LOD with
            // packed depth output when non-comparison hardware depth texture reads are unavailable.
            let timestamp_writes = self
                .gpu_profiler
                .begin_pass(crate::gpu_profiler::PassCategory::Opaque);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Opaque particle intersection depth"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &ctx.target.soft_depth,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &ctx.target.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes,
                ..Default::default()
            });
            self.set_world_viewport(&mut pass, ctx.target.size);
            let _ = self.draw_camera_opaque_batches(
                &mut pass,
                &OpaquePassContext {
                    batches: ctx.batches,
                    visible: ctx.visible_opaque,
                    instances: ctx.instances,
                    instance_world_bounds: ctx.instance_world_bounds,
                    frustum: ctx.camera_frustum,
                    mode: CameraOpaquePass::SoftDepth,
                    sample_count: 1,
                    has_debug_lines: ctx.has_debug_lines,
                },
                visible_instances,
                bundle_ops,
                bundle_op_batches,
            );
            self.soft_depth_geometry_passes = self.soft_depth_geometry_passes.saturating_add(1);
        }
    }

    pub(super) fn encode_lit_scene_pass<'t, 'xy>(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        ctx: &LitSceneContext<'_>,
        visible_instances: &mut Vec<u32>,
        bundle_ops: &mut Vec<render_bundle::BundleDrawOp>,
        bundle_op_batches: &mut Vec<usize>,
        merged_transparent: Option<(
            &TransparentPassContext<'t>,
            &mut Vec<trails::XyDraw<'xy>>,
            &[usize],
        )>,
    ) -> (u32, u32, u32) {
        if self.sky_settings.enabled {
            self.sky_pass.upload(
                &self.queue,
                &sky::SkyParams {
                    sky: &self.sky_settings,
                    light_direction: self.light_direction,
                    light_color: self.light_color,
                    fog_sun_scatter: self.fog_sun_scatter,
                    view_projection: self.view_projection,
                    eye: self.effective_camera().eye(),
                    time_seconds: self.presentation_time,
                },
            );
        }
        let mut opaque_front_to_back_draws = 0u32;
        let mut main_culled_draws = 0u32;
        let mut main_culled_instances = 0u32;
        let pass_samples = if ctx.target.color_msaa.is_some() {
            4
        } else {
            1
        };
        self.dispatch_world_particles_for_view(encoder, pass_samples, ctx.target.oit.is_some());
        self.vat_last_draws = 0;
        self.vat_last_instances = 0;
        if !self.vat_prepared_draws.is_empty()
            && let Some(vat_pipeline) = self.vat_pipeline.as_mut()
        {
            vat_pipeline.ensure_color_target(
                &self.device,
                self.active_accumulation.format(),
                pass_samples,
            );
            let light_dir = self.light_direction.normalize_or(Vec3::Y);
            let ambient_intensity = self
                .ambient
                .x
                .max(self.ambient.y)
                .max(self.ambient.z)
                .max(0.25);
            vat_pipeline.update_camera(
                &self.queue,
                &crate::vat::VatCameraUniforms {
                    view_projection: self.view_projection.to_cols_array_2d(),
                    light_direction: [light_dir.x, light_dir.y, light_dir.z, ambient_intensity],
                    light_color: [
                        self.light_color.x,
                        self.light_color.y,
                        self.light_color.z,
                        self.exposure,
                    ],
                    ambient_color: [self.ambient.x, self.ambient.y, self.ambient.z, 0.0],
                },
            );
        }
        let (color_view, resolve_target, depth_view) =
            match (&ctx.target.color_msaa, &ctx.target.depth_msaa) {
                (Some(color_msaa), Some(depth_msaa)) => {
                    (color_msaa, Some(&ctx.target.scene), depth_msaa)
                }
                _ => (&ctx.target.scene, None, &ctx.target.depth),
            };
        let is_primary_view = self.active_camera_slot == 0;
        let is_pixel_mode = self
            .render_cache
            .borrow()
            .presentation_config
            .pixel
            .is_some()
            || self.active_accumulation == post::Accumulation::Rgba8UnormSrgb;
        let has_z_prepass_batches = !ctx.visible_opaque.is_empty()
            && ctx
                .visible_opaque
                .iter()
                .any(|&(idx, _)| z_prepass::ZPrepassState::is_batch_eligible(&ctx.batches[idx]));
        let use_z_prepass =
            self.z_prepass.enabled && is_primary_view && !is_pixel_mode && has_z_prepass_batches;
        if use_z_prepass {
            let mut compiled = self.z_prepass.ensure_depth_pipeline(
                z_prepass::ZPrepassDepthInputs {
                    device: &self.device,
                    shader: self.scene_builder.shader(),
                    camera_layout: &self.camera_layout,
                    skin_layout: &self.skin_layout,
                    pipeline_cache: self.pipeline_cache.as_ref(),
                },
                pass_samples,
            );
            if self.tiled_lighting_enabled() {
                self.ensure_tiled_shadow_layout();
                let tiled_shadow_layout = self
                    .tiled_shadow_layout
                    .as_ref()
                    .expect("tiled shadow layout initialized");
                compiled += self.z_prepass.ensure_color_equal_tiled_pipeline(
                    z_prepass::ZPrepassTiledInputs {
                        device: &self.device,
                        shader_cache: &mut self.shader_cache,
                        camera_layout: &self.camera_layout,
                        tiled_shadow_layout,
                        material_layout: &self.material_layout,
                        skin_layout: &self.skin_layout,
                        pipeline_cache: self.pipeline_cache.as_ref(),
                    },
                    self.active_accumulation,
                    pass_samples,
                );
            } else {
                compiled += self.z_prepass.ensure_color_equal_pipeline(
                    &self.device,
                    self.scene_builder.shader(),
                    self.scene_builder.material_pipeline_layout(),
                    self.active_accumulation,
                    pass_samples,
                    self.pipeline_cache.as_ref(),
                );
            }
            self.pipeline_prepares += compiled;
            let timestamp_writes = self
                .gpu_profiler
                .begin_pass(crate::gpu_profiler::PassCategory::ZPrepass);
            let mut z_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Opaque Z-prepass (depth only)"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes,
                ..Default::default()
            });
            self.set_world_viewport(&mut z_pass, ctx.target.size);
            let (z_drawn, _, _) = self.draw_camera_opaque_batches(
                &mut z_pass,
                &OpaquePassContext {
                    batches: ctx.batches,
                    visible: ctx.visible_opaque,
                    instances: ctx.instances,
                    instance_world_bounds: ctx.instance_world_bounds,
                    frustum: ctx.camera_frustum,
                    mode: CameraOpaquePass::DepthPrepass,
                    sample_count: pass_samples,
                    has_debug_lines: ctx.has_debug_lines,
                },
                visible_instances,
                bundle_ops,
                bundle_op_batches,
            );
            self.z_prepass.draws = self.z_prepass.draws.saturating_add(u64::from(z_drawn));
            self.z_prepass.frames = self.z_prepass.frames.saturating_add(1);
        }
        // Depth-bounded 2.5D Forward+: refine tile light lists using completed Z-prepass depth
        // whenever all lit meshes in this view were depth-written by the Z-prepass.
        if use_z_prepass && self.tiled_lighting_enabled() {
            let all_opaque_in_z_prepass = ctx
                .visible_opaque
                .iter()
                .all(|&(idx, _)| z_prepass::ZPrepassState::is_batch_eligible(&ctx.batches[idx]));
            let has_transparent_lit_meshes =
                merged_transparent.as_ref().is_some_and(|(tctx, _, _)| {
                    tctx.transparent_draws
                        .iter()
                        .any(|draw| matches!(draw, TransparentDraw::Mesh(_)))
                });
            let depth_readable = pass_samples == 1
                || self
                    .post_passes
                    .depth_pack
                    .as_ref()
                    .is_some_and(post::DepthPack::msaa_supported);
            if all_opaque_in_z_prepass
                && !has_transparent_lit_meshes
                && self.vat_prepared_draws.is_empty()
                && ctx.target.oit.is_none()
                && ctx.target.outline.is_none()
                && depth_readable
                && let Some(culler) = self.tiled_culler.as_mut()
            {
                let timestamp_writes = self
                    .gpu_profiler
                    .begin_compute_pass(crate::gpu_profiler::PassCategory::Lighting25d);
                culler.dispatch_depth_25d_profiled(
                    &self.device,
                    encoder,
                    depth_view,
                    pass_samples == 4,
                    timestamp_writes,
                );
            }
        }
        {
            let sky_only = self.sky_settings.enabled
                && ctx.grid_count == 0
                && ctx.visible_opaque.is_empty()
                && self.vat_prepared_draws.is_empty()
                && ctx.cutout_batches.is_empty()
                && merged_transparent.is_none();
            let pass_category = if sky_only {
                crate::gpu_profiler::PassCategory::Sky
            } else {
                crate::gpu_profiler::PassCategory::Opaque
            };
            let timestamp_writes = self.gpu_profiler.begin_pass(pass_category);
            // The scene target decodes/encodes sRGB around blending on both browser backends.
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Lit scene and editor overlays"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    depth_slice: None,
                    resolve_target,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: srgb_clear_channel(f64::from(self.clear_color[0])),
                            g: srgb_clear_channel(f64::from(self.clear_color[1])),
                            b: srgb_clear_channel(f64::from(self.clear_color[2])),
                            a: 1.,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: if use_z_prepass {
                            wgpu::LoadOp::Load
                        } else {
                            wgpu::LoadOp::Clear(1.)
                        },
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes,
                ..Default::default()
            });
            self.set_world_viewport(&mut pass, ctx.target.size);
            if self.sky_settings.enabled {
                self.sky_pass
                    .draw(&mut pass, self.active_accumulation, pass_samples);
            }
            // The editor grid is a background reference. Draw it first without depth writes so
            // opaque geometry covers it consistently, including low-precision WebGL depth paths.
            if ctx.grid_count > 0 {
                pass.set_pipeline(if pass_samples == 4 {
                    &self.msaa_scene_pipelines().grid
                } else {
                    &self.scene_pipelines().grid
                });
                pass.set_bind_group(0, self.active_camera_group(), &[]);
                pass.set_vertex_buffer(0, self.line_buffer.slice(..));
                pass.draw(0..ctx.grid_count, 0..1);
            }
            if !ctx.visible_opaque.is_empty() {
                let (drawn, cd, ci) = self.draw_camera_opaque_batches(
                    &mut pass,
                    &OpaquePassContext {
                        batches: ctx.batches,
                        visible: ctx.visible_opaque,
                        instances: ctx.instances,
                        instance_world_bounds: ctx.instance_world_bounds,
                        frustum: ctx.camera_frustum,
                        mode: if use_z_prepass {
                            CameraOpaquePass::ColorDepthEqual
                        } else {
                            CameraOpaquePass::Color
                        },
                        sample_count: pass_samples,
                        has_debug_lines: ctx.has_debug_lines,
                    },
                    visible_instances,
                    bundle_ops,
                    bundle_op_batches,
                );
                if ctx.camera_frustum.is_some() {
                    opaque_front_to_back_draws = drawn;
                }
                main_culled_draws = main_culled_draws.saturating_add(cd);
                main_culled_instances = main_culled_instances.saturating_add(ci);
            }
            if !self.vat_prepared_draws.is_empty()
                && let Some(vat_pipeline) = self.vat_pipeline.as_ref()
            {
                for draw in &self.vat_prepared_draws {
                    if draw.instance_count == 0 {
                        continue;
                    }
                    if let Some(loaded) = self.vat_atlases.get(&draw.atlas_id) {
                        vat_pipeline.draw(
                            &mut pass,
                            &loaded.color_bind_group,
                            &loaded.gpu_mesh,
                            &self.vat_instance_pool[draw.pool_slot],
                            draw.instance_count,
                        );
                        self.vat_last_draws = self.vat_last_draws.saturating_add(1);
                        self.vat_last_instances =
                            self.vat_last_instances.saturating_add(draw.instance_count);
                    }
                }
            }
            self.draw_cutout_color(
                &mut pass,
                ctx.cutout_batches,
                ctx.cutout_materials,
                ctx.sprite_materials,
                ctx.sprite_material_slots,
                &ctx.target.soft.group,
            );
            if let Some((transparent_ctx, xy_draws, xy_materials)) = merged_transparent {
                let (sorted_cd, sorted_ci) = self.record_sorted_transparent_and_xy_draws(
                    &mut pass,
                    transparent_ctx,
                    xy_draws,
                    xy_materials,
                    pass_samples,
                );
                main_culled_draws = main_culled_draws.saturating_add(sorted_cd);
                main_culled_instances = main_culled_instances.saturating_add(sorted_ci);
            }
        }
        if let Some(outlines) = &ctx.target.outline {
            let params = outline::Params::new(
                self.render_cache
                    .borrow()
                    .presentation_config
                    .pixel
                    .as_ref()
                    .map(|pixel| &pixel.outlines),
                // The raster projection with the viewport it was drawn into.
                self.view_projection,
                self.world_viewport(ctx.target.size),
                &self.render_camera,
            );
            let timestamp_writes = self
                .gpu_profiler
                .begin_pass(crate::gpu_profiler::PassCategory::Opaque);
            self.post_passes.outline.draw(
                &self.queue,
                encoder,
                outline::DrawArgs {
                    target: outlines,
                    output: &ctx.target.scene,
                    frame: &self.outline_frame,
                    params: &params,
                    accumulation: self.active_accumulation,
                },
                timestamp_writes,
            );
            self.outline_params = Some(params);
            self.outline_pass_count += 1;
        }
        (
            opaque_front_to_back_draws,
            main_culled_draws,
            main_culled_instances,
        )
    }

    pub(super) fn encode_oit_passes(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        ctx: &TransparentPassContext<'_>,
    ) -> (u32, u32) {
        let mut culled_draws = 0u32;
        let mut culled_instances = 0u32;
        let Some(targets) = &ctx.target.oit else {
            return (0, 0);
        };
        let soft_group = &ctx.target.soft.group;
        // WebGL lacks independent MRT blending. Separate passes implement
        // exactly the same equations without requiring that downlevel flag.
        for (phase, view, clear) in [
            (
                oit::Phase::Accumulation,
                &targets.accumulation,
                wgpu::Color::TRANSPARENT,
            ),
            (
                oit::Phase::Revealage,
                &targets.revealage,
                wgpu::Color::WHITE,
            ),
        ] {
            let timestamp_writes = self
                .gpu_profiler
                .begin_pass(crate::gpu_profiler::PassCategory::Transparent);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Weighted transparent accumulation/revealage"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &ctx.target.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes,
                ..Default::default()
            });
            self.set_world_viewport(&mut pass, ctx.target.size);
            let mut state = TransparentPassState::default();
            for (draw, &material_index) in ctx
                .transparent_draws
                .iter()
                .zip(ctx.transparent_materials.iter())
            {
                if !draw.additive() {
                    if let TransparentDraw::Mesh(index) = draw {
                        let batch = &ctx.batches[*index];
                        if let Some(frustum) = ctx.camera_frustum
                            && let Some((bmin, bmax)) = batch.world_bounds
                        {
                            match frustum.classify_aabb(bmin, bmax) {
                                gpu_bounds::FrustumContainment::Outside => {
                                    if phase == oit::Phase::Accumulation {
                                        culled_draws = culled_draws.saturating_add(1);
                                        culled_instances = culled_instances
                                            .saturating_add(batch.end.saturating_sub(batch.start));
                                    }
                                    continue;
                                }
                                gpu_bounds::FrustumContainment::Intersecting
                                    if batch.end.saturating_sub(batch.start) > 1
                                        && (batch.end as usize)
                                            <= ctx.instance_world_bounds.len() =>
                                {
                                    let mut run_start: Option<u32> = None;
                                    let mut drew_any = false;
                                    for idx in batch.start..batch.end {
                                        let (imin, imax) = ctx.instance_world_bounds[idx as usize];
                                        if frustum.intersects_aabb(imin, imax) {
                                            if run_start.is_none() {
                                                run_start = Some(idx);
                                            }
                                        } else {
                                            if phase == oit::Phase::Accumulation {
                                                culled_instances =
                                                    culled_instances.saturating_add(1);
                                            }
                                            if let Some(start) = run_start.take() {
                                                self.draw_transparent_mesh_range(
                                                    &mut pass,
                                                    batch,
                                                    start..idx,
                                                    Some(phase),
                                                    1,
                                                    &mut state,
                                                );
                                                drew_any = true;
                                            }
                                        }
                                    }
                                    if let Some(start) = run_start {
                                        self.draw_transparent_mesh_range(
                                            &mut pass,
                                            batch,
                                            start..batch.end,
                                            Some(phase),
                                            1,
                                            &mut state,
                                        );
                                        drew_any = true;
                                    }
                                    if !drew_any && phase == oit::Phase::Accumulation {
                                        culled_draws = culled_draws.saturating_add(1);
                                    }
                                    continue;
                                }
                                _ => {}
                            }
                        }
                    }
                    let (material, material_slot) = match (draw, material_index) {
                        (TransparentDraw::Mesh(index), _) => (
                            &*ctx.batches[*index].material,
                            ctx.batches[*index].material_slot,
                        ),
                        (_, Some(idx)) => {
                            (&ctx.sprite_materials[idx], ctx.sprite_material_slots[idx])
                        }
                        (_, None) => unreachable!(),
                    };
                    self.draw_transparent(
                        &mut pass,
                        draw,
                        ctx.batches,
                        super::batches::TransparentDrawTarget {
                            material,
                            material_slot,
                            soft: soft_group,
                            weighted: Some(phase),
                            sample_count: 1,
                        },
                        &mut state,
                    );
                }
            }
            self.draw_gpu_particles(
                &mut pass,
                ctx.entities,
                ctx.gpu_visible,
                soft_group,
                gpu_particles::GpuParticleDrawMode {
                    weighted: Some(phase),
                    additive_only: false,
                    sample_count: 1,
                },
            );
            self.draw_world_particles_in_pass(
                &mut pass,
                soft_group,
                gpu_particles::GpuParticleDrawMode {
                    weighted: Some(phase),
                    additive_only: false,
                    sample_count: 1,
                },
            );
        }
        let timestamp_writes = self
            .gpu_profiler
            .begin_pass(crate::gpu_profiler::PassCategory::Transparent);
        self.oit
            .as_ref()
            .unwrap()
            .resolve(encoder, ctx.target, self.active_hdr, timestamp_writes);
        (culled_draws, culled_instances)
    }

    pub(super) fn encode_sorted_transparent_and_xy_pass<'t, 'xy>(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        ctx: &TransparentPassContext<'t>,
        xy_draws: &mut Vec<trails::XyDraw<'xy>>,
        xy_materials: &[usize],
    ) -> (u32, u32) {
        let has_sorted_pass_draws = !xy_draws.is_empty()
            || !ctx.gpu_visible.is_empty()
            || self.has_active_world_particles()
            || ctx
                .transparent_draws
                .iter()
                .any(|draw| !ctx.weighted || draw.additive());
        if !has_sorted_pass_draws {
            return (0, 0);
        }
        let (color_view, resolve_target, depth_view, sample_count) = if ctx.target.oit.is_none()
            && let (Some(color_msaa), Some(depth_msaa)) =
                (&ctx.target.color_msaa, &ctx.target.depth_msaa)
        {
            (color_msaa, Some(&ctx.target.scene), depth_msaa, 4u32)
        } else {
            (&ctx.target.scene, None, &ctx.target.depth, 1u32)
        };
        let timestamp_writes = self
            .gpu_profiler
            .begin_pass(crate::gpu_profiler::PassCategory::Transparent);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Sorted or additive transparency and XY overlays"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color_view,
                depth_slice: None,
                resolve_target,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes,
            ..Default::default()
        });
        self.set_world_viewport(&mut pass, ctx.target.size);
        self.record_sorted_transparent_and_xy_draws(
            &mut pass,
            ctx,
            xy_draws,
            xy_materials,
            sample_count,
        )
    }

    fn record_sorted_transparent_and_xy_draws<'t, 'xy>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        ctx: &TransparentPassContext<'t>,
        xy_draws: &mut Vec<trails::XyDraw<'xy>>,
        xy_materials: &[usize],
        sample_count: u32,
    ) -> (u32, u32) {
        let mut culled_draws = 0u32;
        let mut culled_instances = 0u32;
        let soft_group = &ctx.target.soft.group;
        let mut transparent_state = TransparentPassState::default();
        for (draw, &material_index) in ctx
            .transparent_draws
            .iter()
            .zip(ctx.transparent_materials.iter())
        {
            if !ctx.weighted || draw.additive() {
                if let TransparentDraw::Mesh(index) = draw {
                    let batch = &ctx.batches[*index];
                    if let Some(frustum) = ctx.camera_frustum
                        && let Some((bmin, bmax)) = batch.world_bounds
                    {
                        match frustum.classify_aabb(bmin, bmax) {
                            gpu_bounds::FrustumContainment::Outside => {
                                culled_draws = culled_draws.saturating_add(1);
                                culled_instances = culled_instances
                                    .saturating_add(batch.end.saturating_sub(batch.start));
                                continue;
                            }
                            gpu_bounds::FrustumContainment::Intersecting
                                if batch.end.saturating_sub(batch.start) > 1
                                    && (batch.end as usize) <= ctx.instance_world_bounds.len() =>
                            {
                                let mut run_start: Option<u32> = None;
                                let mut drew_any = false;
                                for idx in batch.start..batch.end {
                                    let (imin, imax) = ctx.instance_world_bounds[idx as usize];
                                    if frustum.intersects_aabb(imin, imax) {
                                        if run_start.is_none() {
                                            run_start = Some(idx);
                                        }
                                    } else {
                                        culled_instances = culled_instances.saturating_add(1);
                                        if let Some(start) = run_start.take() {
                                            self.draw_transparent_mesh_range(
                                                pass,
                                                batch,
                                                start..idx,
                                                None,
                                                sample_count,
                                                &mut transparent_state,
                                            );
                                            drew_any = true;
                                        }
                                    }
                                }
                                if let Some(start) = run_start {
                                    self.draw_transparent_mesh_range(
                                        pass,
                                        batch,
                                        start..batch.end,
                                        None,
                                        sample_count,
                                        &mut transparent_state,
                                    );
                                    drew_any = true;
                                }
                                if !drew_any {
                                    culled_draws = culled_draws.saturating_add(1);
                                }
                                continue;
                            }
                            _ => {}
                        }
                    }
                }
                let (material, material_slot) = match (draw, material_index) {
                    (TransparentDraw::Mesh(index), _) => (
                        &*ctx.batches[*index].material,
                        ctx.batches[*index].material_slot,
                    ),
                    (_, Some(idx)) => (&ctx.sprite_materials[idx], ctx.sprite_material_slots[idx]),
                    (_, None) => unreachable!(),
                };
                self.draw_transparent(
                    pass,
                    draw,
                    ctx.batches,
                    super::batches::TransparentDrawTarget {
                        material,
                        material_slot,
                        soft: soft_group,
                        weighted: None,
                        sample_count,
                    },
                    &mut transparent_state,
                );
            }
        }
        let mut xy_quad_pipeline: Option<(Option<interner::ProgramId>, bool)> = None;
        let mut xy_quad_texture: Option<(Option<&str>, bool)> = None;
        let mut xy_quad_material_slot: Option<usize> = None;
        let mut xy_quad_shared_bound = false;
        let mut xy_trail_state = TransparentPassState::default();
        for (draw, &material_index) in xy_draws.drain(..).zip(xy_materials.iter()) {
            let material = &ctx.sprite_materials[material_index];
            let material_slot = ctx.sprite_material_slots[material_index];
            let trails::XyDraw::Quads(batch) = draw else {
                if let trails::XyDraw::Trail(batch) = draw {
                    self.draw_trail_batch(
                        pass,
                        &batch,
                        super::batches::TransparentDrawTarget {
                            material,
                            material_slot,
                            soft: soft_group,
                            weighted: None,
                            sample_count,
                        },
                        &mut xy_trail_state,
                    );
                    xy_quad_pipeline = None;
                    xy_quad_texture = None;
                    xy_quad_material_slot = None;
                    xy_quad_shared_bound = false;
                }
                continue;
            };
            xy_trail_state = TransparentPassState::default();
            let pipeline_key = (material.program, batch.additive);
            if xy_quad_pipeline != Some(pipeline_key) {
                if let Some(id) = material.program {
                    let programs = self.programs.borrow();
                    pass.set_pipeline(programs.programs.by_id(id).sprite_pipeline_for(
                        self.active_hdr,
                        batch.additive,
                        sample_count,
                    ));
                } else if sample_count == 4 {
                    let pipelines = self.msaa_scene_pipelines();
                    pass.set_pipeline(if batch.additive {
                        &pipelines.additive_sprites
                    } else {
                        &pipelines.sprites
                    });
                } else {
                    pass.set_pipeline(if batch.additive {
                        &self.scene_pipelines().additive_sprites
                    } else {
                        &self.scene_pipelines().sprites
                    });
                }
                xy_quad_pipeline = Some(pipeline_key);
            }
            if !xy_quad_shared_bound {
                pass.set_bind_group(0, self.active_camera_group(), &[]);
                pass.set_bind_group(3, soft_group, &[]);
                pass.set_vertex_buffer(0, self.sprite_buffer.slice(..));
                xy_quad_shared_bound = true;
            }
            let tex_key = (batch.texture, batch.linear);
            if xy_quad_texture != Some(tex_key) {
                pass.set_bind_group(1, self.quad_texture(&batch), &[]);
                xy_quad_texture = Some(tex_key);
            }
            if xy_quad_material_slot != Some(material_slot) {
                pass.set_bind_group(2, &self.materials.binding(material_slot).group, &[]);
                xy_quad_material_slot = Some(material_slot);
            }
            pass.draw(0..6, batch.start..batch.end);
        }
        self.draw_gpu_particles(
            pass,
            ctx.entities,
            ctx.gpu_visible,
            soft_group,
            gpu_particles::GpuParticleDrawMode {
                weighted: None,
                additive_only: ctx.weighted,
                sample_count,
            },
        );
        self.draw_world_particles_in_pass(
            pass,
            soft_group,
            gpu_particles::GpuParticleDrawMode {
                weighted: None,
                additive_only: ctx.weighted,
                sample_count,
            },
        );
        (culled_draws, culled_instances)
    }

    pub(super) fn encode_post_and_overlay_passes(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &post::Target,
        settings: &engine_model::PostProcessSettings,
        post_materials: &[MaterialKey],
        post_material_slots: &[usize],
        line_counts: OverlayLineCounts,
    ) {
        if let Some(effects) = &target.effects {
            effects.upload_time(&self.queue, self.presentation_time);
            let programs = self.programs.borrow();
            for (index, (material, &material_slot)) in post_materials
                .iter()
                .zip(post_material_slots.iter())
                .enumerate()
            {
                let program = programs
                    .programs
                    .by_id(material.program.unwrap())
                    .post
                    .as_ref()
                    .expect("post domain was admitted");
                let pipeline = if self.active_hdr {
                    program.hdr.as_ref().unwrap_or(&program.ldr)
                } else {
                    &program.ldr
                };
                let timestamp_writes = self
                    .gpu_profiler
                    .begin_pass(crate::gpu_profiler::PassCategory::Post);
                effects.encode(
                    encoder,
                    pipeline,
                    &self.materials.binding(material_slot).group,
                    index,
                    post_materials.len(),
                    timestamp_writes,
                );
            }
            self.post_pass_count += post_materials.len();
        }
        let needs_depth_post = (settings.ssao.enabled && settings.ssao.intensity > 0.)
            || (settings.dof.enabled && settings.dof.max_blur > 0.)
            || (settings.contact_shadows.enabled && settings.contact_shadows.intensity > 0.);
        let (ssao_camera, uber_camera, post_vp) = if needs_depth_post {
            let cam = self.effective_camera();
            let projection = self.soft_depth_projection(target.size);
            (
                Some(tone::SsaoCamera::from_view(&cam, target.size, projection)),
                tone::UberPostCamera::from_view(&cam, target.size, projection),
                Some(projection.to_cols_array_2d()),
            )
        } else {
            (None, None, None)
        };
        let sun_dir = (-self.light_direction).normalize_or_zero().to_array();
        self.post_pass_count += self
            .post_passes
            .tone
            .process_with_lighting_and_uber_profiled(
                &self.queue,
                encoder,
                &target.post,
                &tone::ToneParams {
                    post: settings,
                    exposure: self.exposure,
                    hdr: self.active_hdr,
                    time_seconds: self.presentation_time,
                    grade: self.grade.as_ref(),
                    ssao_camera,
                },
                sun_dir,
                post_vp,
                uber_camera,
                Some(&mut self.gpu_profiler),
            );
        let has_overlay_lines = line_counts.debug_depth_end > line_counts.editor_count
            || line_counts.editor_count > line_counts.grid_count
            || line_counts.total_lines > line_counts.debug_depth_end;
        if has_overlay_lines {
            let timestamp_writes = self
                .gpu_profiler
                .begin_pass(crate::gpu_profiler::PassCategory::Post);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Editor overlays after tone mapping"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target.output(settings.fxaa),
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes,
                ..Default::default()
            });
            self.set_world_viewport(&mut pass, target.size);
            pass.set_vertex_buffer(0, self.line_buffer.slice(..));
            pass.set_bind_group(0, self.active_camera_group(), &[]);
            if line_counts.debug_depth_end > line_counts.editor_count {
                pass.set_pipeline(&self.debug_depth_pipeline);
                pass.draw(line_counts.editor_count..line_counts.debug_depth_end, 0..1);
            }
            pass.set_pipeline(&self.overlay_pipeline);
            if line_counts.editor_count > line_counts.grid_count {
                pass.draw(line_counts.grid_count..line_counts.editor_count, 0..1);
            }
            if line_counts.total_lines > line_counts.debug_depth_end {
                pass.draw(line_counts.debug_depth_end..line_counts.total_lines, 0..1);
            }
        }
    }
}
