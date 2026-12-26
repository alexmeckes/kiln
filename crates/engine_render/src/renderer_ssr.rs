//! Hi-Z Screen-Space Reflections (SSR) Compute Pass with Zero-Cost WebGL2 IBL Fallback.
//!
//! Native/WebGPU path:
//! - Traces reflected rays hierarchically through Kiln's existing SPD Hi-Z `R32Float` depth
//!   pyramid (`ssr_compute.wgsl::ssr_trace_hiz`), applying view-space thickness rejection,
//!   4-step binary sub-pixel refinement, roughness cone fade, screen-edge vignette fade,
//!   and seamless blend back to procedural sky/IBL reflection on miss.
//! - Exposes the resulting SSR texture view (`ssr_view()`) for downstream consumers such as
//!   `WaterRenderer`, and optionally composites Fresnel-weighted reflections directly into
//!   the HDR scene target (`vs_ssr_composite` / `fs_ssr_composite`).
//!
//! WebGL2 / constrained adapter path:
//! - Clean zero-cost no-op (downstream surfaces automatically fall back to IBL reflections).

use bytemuck::{Pod, Zeroable};
use engine_model::{SkySettings, SsrConfig};
use glam::{Mat4, Vec3};

pub const SSR_COMPUTE_WGSL: &str = include_str!("ssr_compute.wgsl");

/// Uniform payload matching `SsrUniforms` in `ssr_compute.wgsl` (320 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct SsrUniforms {
    pub view_proj: [[f32; 4]; 4],
    pub inv_view_proj: [[f32; 4]; 4],
    pub view_matrix: [[f32; 4]; 4],
    pub eye_frame: [f32; 4],
    pub ray_params: [f32; 4],
    pub fade_params: [f32; 4],
    pub sun_roughness: [f32; 4],
    pub sky_zenith: [f32; 4],
    pub sky_horizon: [f32; 4],
    pub sky_ground: [f32; 4],
    pub dims: [u32; 4],
}

const _: () = assert!(std::mem::size_of::<SsrUniforms>() == 320);

/// Per-view camera and lighting parameters for SSR tracing.
#[derive(Clone, Copy, Debug)]
pub struct SsrFrameParams<'a> {
    pub view_proj: Mat4,
    pub view_matrix: Mat4,
    pub eye: Vec3,
    pub sun_direction: Vec3,
    pub sky: &'a SkySettings,
    pub full_size: [u32; 2],
    pub hiz_mips: u32,
}

impl SsrUniforms {
    pub fn from_config(config: &SsrConfig, frame: &SsrFrameParams<'_>, frame_index: u32) -> Self {
        let sun_dir = frame.sun_direction.normalize_or(Vec3::Y);
        let sky = frame.sky;
        Self {
            view_proj: frame.view_proj.to_cols_array_2d(),
            inv_view_proj: frame.view_proj.inverse().to_cols_array_2d(),
            view_matrix: frame.view_matrix.to_cols_array_2d(),
            eye_frame: [
                frame.eye.x,
                frame.eye.y,
                frame.eye.z,
                (frame_index % 1024) as f32,
            ],
            ray_params: [
                config.max_distance.clamp(0.5, 500.0),
                config.max_steps.clamp(8, 128) as f32,
                config.thickness.clamp(0.005, 20.0),
                config.stride.clamp(0.25, 8.0),
            ],
            fade_params: [
                config.max_roughness.clamp(0.01, 1.0),
                config.intensity.clamp(0.0, 4.0),
                config.edge_fade.clamp(0.01, 0.5),
                config.ibl_fallback_intensity.clamp(0.0, 4.0),
            ],
            sun_roughness: [
                sun_dir.x,
                sun_dir.y,
                sun_dir.z,
                config.surface_roughness.clamp(0.0, 1.0),
            ],
            sky_zenith: [
                sky.zenith_color[0],
                sky.zenith_color[1],
                sky.zenith_color[2],
                1.0,
            ],
            sky_horizon: [
                sky.horizon_color[0],
                sky.horizon_color[1],
                sky.horizon_color[2],
                1.0,
            ],
            sky_ground: [
                sky.ground_color[0],
                sky.ground_color[1],
                sky.ground_color[2],
                1.0,
            ],
            dims: [
                frame.full_size[0].max(1),
                frame.full_size[1].max(1),
                frame.hiz_mips.max(1),
                0,
            ],
        }
    }
}

/// Telemetry & status snapshot for Hi-Z SSR.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SsrStats {
    pub supported: bool,
    pub enabled: bool,
    pub active_last_frame: bool,
    pub frames_traced: u64,
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
struct SsrComputeResources {
    trace_layout: wgpu::BindGroupLayout,
    trace_pipeline: wgpu::ComputePipeline,
    composite_layout: wgpu::BindGroupLayout,
    composite_ldr: wgpu::RenderPipeline,
    composite_hdr: Option<wgpu::RenderPipeline>,
    composite_srgb: wgpu::RenderPipeline,
    uniform_buffer: wgpu::Buffer,
    linear_sampler: wgpu::Sampler,
    output_size: [u32; 2],
    output_tex: Option<wgpu::Texture>,
    output_view: Option<wgpu::TextureView>,
    composite_bg: Option<wgpu::BindGroup>,
}

/// GPU Hi-Z Screen-Space Reflections controller.
/// Gracefully degrades to a zero-cost IBL fallback on WebGL2 / adapters without compute.
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub struct SsrRenderer {
    compute: Option<SsrComputeResources>,
    _dummy_tex: wgpu::Texture,
    dummy_view: wgpu::TextureView,
    frame_index: u32,
    stats: SsrStats,
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
impl SsrRenderer {
    pub fn detect_supported(device: &wgpu::Device) -> bool {
        let limits = device.limits();
        limits.max_compute_invocations_per_workgroup >= 64
            && limits.max_compute_workgroup_size_x >= 8
            && limits.max_compute_workgroup_size_y >= 8
            && limits.max_storage_textures_per_shader_stage >= 1
    }

    fn build_composite_pipeline(
        device: &wgpu::Device,
        pipeline_layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        format: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("SSR scene composite pipeline"),
            layout: Some(pipeline_layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_ssr_composite"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("fs_ssr_composite"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: pipeline_cache,
        })
    }

    pub fn new(
        device: &wgpu::Device,
        hdr_supported: bool,
        compute_supported: bool,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let dummy_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("SSR 1x1 transparent dummy"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let dummy_view = dummy_tex.create_view(&Default::default());

        let supported = compute_supported && Self::detect_supported(device);
        let compute = supported.then(|| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Hi-Z SSR compute + composite shader"),
                source: wgpu::ShaderSource::Wgsl(SSR_COMPUTE_WGSL.into()),
            });
            let trace_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("SSR Hi-Z trace bind group layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(
                                std::mem::size_of::<SsrUniforms>() as u64,
                            ),
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::StorageTexture {
                            access: wgpu::StorageTextureAccess::WriteOnly,
                            format: wgpu::TextureFormat::Rgba16Float,
                            view_dimension: wgpu::TextureViewDimension::D2,
                        },
                        count: None,
                    },
                ],
            });
            let trace_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("SSR Hi-Z trace pipeline layout"),
                bind_group_layouts: &[Some(&trace_layout)],
                immediate_size: 0,
            });
            let trace_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("SSR Hi-Z trace pipeline"),
                layout: Some(&trace_pl),
                module: &shader,
                entry_point: Some("ssr_trace_hiz"),
                compilation_options: Default::default(),
                cache: pipeline_cache,
            });

            let composite_layout =
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("SSR composite bind group layout"),
                    entries: &[
                        wgpu::BindGroupLayoutEntry {
                            binding: 4,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                                view_dimension: wgpu::TextureViewDimension::D2,
                                multisampled: false,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 5,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                            count: None,
                        },
                    ],
                });
            let composite_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("SSR composite pipeline layout"),
                bind_group_layouts: &[Some(&composite_layout)],
                immediate_size: 0,
            });
            let composite_ldr = Self::build_composite_pipeline(
                device,
                &composite_pl,
                &shader,
                wgpu::TextureFormat::Rgba8Unorm,
                pipeline_cache,
            );
            let composite_hdr = hdr_supported.then(|| {
                Self::build_composite_pipeline(
                    device,
                    &composite_pl,
                    &shader,
                    wgpu::TextureFormat::Rgba16Float,
                    pipeline_cache,
                )
            });
            let composite_srgb = Self::build_composite_pipeline(
                device,
                &composite_pl,
                &shader,
                wgpu::TextureFormat::Rgba8UnormSrgb,
                pipeline_cache,
            );
            let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("SSR uniforms"),
                size: std::mem::size_of::<SsrUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("SSR linear clamp sampler"),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Nearest,
                ..Default::default()
            });
            SsrComputeResources {
                trace_layout,
                trace_pipeline,
                composite_layout,
                composite_ldr,
                composite_hdr,
                composite_srgb,
                uniform_buffer,
                linear_sampler,
                output_size: [0, 0],
                output_tex: None,
                output_view: None,
                composite_bg: None,
            }
        });

        Self {
            compute,
            _dummy_tex: dummy_tex,
            dummy_view,
            frame_index: 0,
            stats: SsrStats {
                supported,
                ..Default::default()
            },
        }
    }

    pub fn supported(&self) -> bool {
        self.compute.is_some()
    }

    pub fn stats(&self) -> SsrStats {
        self.stats
    }

    /// Return the current SSR reflection texture view if traced this frame, or a 1x1 transparent dummy.
    pub fn reflection_view(&self) -> (&wgpu::TextureView, bool) {
        if self.stats.active_last_frame
            && let Some(c) = self.compute.as_ref()
            && let Some(v) = c.output_view.as_ref()
        {
            return (v, true);
        }
        (&self.dummy_view, false)
    }

    /// Dispatch Hi-Z SSR compute raymarching and optionally composite onto `scene_view`.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        config: &SsrConfig,
        frame: &SsrFrameParams<'_>,
        scene_view: &wgpu::TextureView,
        scene_format: wgpu::TextureFormat,
        hiz_pyramid_view: Option<&wgpu::TextureView>,
    ) {
        self.stats.enabled = config.is_active();
        if !config.is_active() || frame.full_size[0] == 0 || frame.full_size[1] == 0 {
            self.stats.active_last_frame = false;
            return;
        }
        let Some(compute) = self.compute.as_mut() else {
            // Zero-cost IBL fallback on WebGL2 / adapters without compute.
            self.stats.active_last_frame = false;
            return;
        };
        let Some(hiz_view) = hiz_pyramid_view else {
            self.stats.active_last_frame = false;
            return;
        };

        let target_size = [frame.full_size[0].max(1), frame.full_size[1].max(1)];
        if compute.output_size != target_size || compute.output_view.is_none() {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("SSR Rgba16Float reflection buffer"),
                size: wgpu::Extent3d {
                    width: target_size[0],
                    height: target_size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::STORAGE_BINDING
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = tex.create_view(&Default::default());
            let composite_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("SSR composite bind group"),
                layout: &compute.composite_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::Sampler(&compute.linear_sampler),
                    },
                ],
            });
            compute.output_size = target_size;
            compute.output_tex = Some(tex);
            compute.output_view = Some(view);
            compute.composite_bg = Some(composite_bg);
        }

        let uniforms = SsrUniforms::from_config(config, frame, self.frame_index);
        queue.write_buffer(&compute.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        let out_view = compute.output_view.as_ref().expect("SSR output view");
        let trace_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("SSR Hi-Z trace bind group"),
            layout: &compute.trace_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: compute.uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(scene_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(hiz_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(out_view),
                },
            ],
        });

        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Hi-Z SSR raymarch compute"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&compute.trace_pipeline);
            pass.set_bind_group(0, &trace_bg, &[]);
            pass.dispatch_workgroups(target_size[0].div_ceil(8), target_size[1].div_ceil(8), 1);
        }

        if config.composite_scene
            && let Some(comp_bg) = compute.composite_bg.as_ref()
        {
            let pipeline = match scene_format {
                wgpu::TextureFormat::Rgba16Float => compute
                    .composite_hdr
                    .as_ref()
                    .unwrap_or(&compute.composite_ldr),
                wgpu::TextureFormat::Rgba8UnormSrgb => &compute.composite_srgb,
                _ => &compute.composite_ldr,
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("SSR scene reflection composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: scene_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, comp_bg, &[]);
            pass.draw(0..3, 0..1);
        }

        self.frame_index = self.frame_index.wrapping_add(1);
        self.stats.active_last_frame = true;
        self.stats.frames_traced = self.stats.frames_traced.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssr_compute_wgsl_validates_with_strict_naga_caps() {
        let module = naga::front::wgsl::parse_str(SSR_COMPUTE_WGSL).unwrap_or_else(|e| {
            panic!(
                "ssr_compute.wgsl parse failed:\n{}",
                e.emit_to_string(SSR_COMPUTE_WGSL)
            )
        });
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("ssr_compute.wgsl must pass strict WebGPU validation");
        let names: Vec<&str> = module
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["ssr_trace_hiz", "vs_ssr_composite", "fs_ssr_composite"]
        );
        assert!(include_str!("source_stamp.rs").contains("ssr_compute.wgsl"));
    }

    #[cfg(feature = "native")]
    #[test]
    fn ssr_reflects_bright_object_onto_reflective_floor_using_hiz_pyramid() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let Ok(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            }))
        else {
            return;
        };
        let Ok((device, queue)) = pollster::block_on(
            adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("SSR GPU test device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::defaults()
                    .using_resolution(adapter.limits())
                    .using_alignment(adapter.limits()),
                memory_hints: wgpu::MemoryHints::default(),
                trace: wgpu::Trace::Off,
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
            }),
        ) else {
            return;
        };

        let w = 64u32;
        let h = 64u32;
        let eye = Vec3::new(0.0, 2.0, 8.0);
        let target = Vec3::new(0.0, 1.0, 0.0);
        let view = Mat4::look_at_rh(eye, target, Vec3::Y);
        let proj = Mat4::perspective_rh(60.0_f32.to_radians(), 1.0, 0.1, 100.0);
        let view_proj = proj * view;
        let inv_vp = view_proj.inverse();

        // Build synthetic depth + scene color buffer:
        // - Horizontal reflective floor at y = 0 (dark gray [0.05, 0.05, 0.05])
        // - Bright red vertical wall at z = -2, y in [0, 6], x in [-4, 4] ([1.0, 0.08, 0.05])
        let mut color_rgba = vec![0u8; (w * h * 4) as usize];
        let mut depth_r32 = vec![1.0f32; (w * h) as usize];

        for py in 0..h {
            for px in 0..w {
                let u = (px as f32 + 0.5) / w as f32;
                let v = (py as f32 + 0.5) / h as f32;
                let ndc = [u * 2.0 - 1.0, 1.0 - v * 2.0];
                let p_near = inv_vp.project_point3(Vec3::new(ndc[0], ndc[1], 0.0));
                let p_far = inv_vp.project_point3(Vec3::new(ndc[0], ndc[1], 1.0));
                let dir = (p_far - p_near).normalize();

                let mut best_t = f32::INFINITY;
                let mut hit_rgb = [5u8, 8, 12];

                // Intersect floor plane y = 0
                if dir.y < -1e-4 {
                    let t = -eye.y / dir.y;
                    let p = eye + dir * t;
                    if t > 0.1 && p.x.abs() <= 12.0 && p.z >= -6.0 && p.z <= 8.0 && t < best_t {
                        best_t = t;
                        hit_rgb = [14, 14, 18];
                    }
                }
                // Intersect bright red wall at z = -2.0
                if dir.z < -1e-4 {
                    let t = (-2.0 - eye.z) / dir.z;
                    let p = eye + dir * t;
                    if t > 0.1 && p.x.abs() <= 4.5 && (0.0..=6.0).contains(&p.y) && t < best_t {
                        best_t = t;
                        hit_rgb = [255, 20, 15];
                    }
                }

                let idx = (py * w + px) as usize;
                color_rgba[idx * 4] = hit_rgb[0];
                color_rgba[idx * 4 + 1] = hit_rgb[1];
                color_rgba[idx * 4 + 2] = hit_rgb[2];
                color_rgba[idx * 4 + 3] = 255;

                if best_t.is_finite() {
                    let hit_p = eye + dir * best_t;
                    let clip = view_proj * hit_p.extend(1.0);
                    depth_r32[idx] = (clip.z / clip.w).clamp(0.0, 1.0);
                }
            }
        }

        let scene_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("SSR test scene"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        queue.write_texture(
            scene_tex.as_image_copy(),
            &color_rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        let scene_view = scene_tex.create_view(&Default::default());

        // Single-mip R32Float Hi-Z depth pyramid (mip_count = 1 for deterministic unit verification;
        // multi-mip traversal is exercised on full SPD Hi-Z in SceneRenderer).
        let hiz_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("SSR test Hi-Z"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            hiz_tex.as_image_copy(),
            bytemuck::cast_slice(&depth_r32),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        let hiz_view = hiz_tex.create_view(&Default::default());

        let mut ssr = SsrRenderer::new(&device, false, true, None);
        assert!(ssr.supported());

        let config = SsrConfig {
            enabled: true,
            max_distance: 24.0,
            max_steps: 64,
            thickness: 0.8,
            max_roughness: 0.6,
            intensity: 1.5,
            edge_fade: 0.05,
            stride: 0.75,
            ibl_fallback_intensity: 0.1,
            composite_scene: true,
            surface_roughness: 0.05,
        };
        let sky = SkySettings::default();
        let frame = SsrFrameParams {
            view_proj,
            view_matrix: view,
            eye,
            sun_direction: Vec3::new(0.4, 0.8, 0.3).normalize(),
            sky: &sky,
            full_size: [w, h],
            hiz_mips: 1,
        };

        let mut encoder = device.create_command_encoder(&Default::default());
        ssr.encode(
            &device,
            &queue,
            &mut encoder,
            &config,
            &frame,
            &scene_view,
            wgpu::TextureFormat::Rgba8Unorm,
            Some(&hiz_view),
        );
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("SSR readback"),
            size: (w * h * 4) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            scene_tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let out = slice.get_mapped_range().unwrap();

        // Check lower-half floor pixels: SSR must reflect the bright red wall onto the dark floor!
        let mut reflected_red_pixels = 0usize;
        for py in 44..60 {
            for px in 16..48 {
                let idx = (py * w + px) as usize * 4;
                let r = out[idx];
                let g = out[idx + 1];
                let b = out[idx + 2];
                if r > g.saturating_add(12) && r > b.saturating_add(12) && r > 28 {
                    reflected_red_pixels += 1;
                }
            }
        }
        assert!(ssr.stats().active_last_frame);
        assert!(
            reflected_red_pixels >= 20,
            "Expected Hi-Z SSR to reflect the bright red wall onto the reflective floor, found only {reflected_red_pixels} reflected pixels"
        );
    }
}
