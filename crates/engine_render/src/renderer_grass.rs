//! Procedural GPU-Instanced Wind-Animated Grass & Foliage Scatter Renderer.
//!
//! Zero external 3D mesh assets required!
//! - Builds a compact tapered 5-segment grass blade template mesh once on GPU.
//! - Uses GPU hardware instancing (`draw_indexed(0..indices, 0, 0..blade_count)`) with
//!   deterministic per-blade integer hashing (`wang_hash`) for placement, yaw, height,
//!   droop, tint, and smooth distance-based LOD thinning.
//! - Evaluates multi-frequency traveling wind-gust waves, directional sun translucency /
//!   subsurface tip lighting, root ambient occlusion, and directional shadow reception.
//! - 100% WebGPU + WebGL2 GLSL ES 300 compatible!

use bytemuck::{Pod, Zeroable};
use engine_model::GrassScatterConfig;
use glam::{Mat4, Vec3};

pub const GRASS_SCATTER_WGSL: &str = include_str!("grass_scatter.wgsl");

/// Procedural grass blade template vertex (12 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct GrassBladeVertex {
    /// `[width_offset in -0.5..0.5, height_t in 0..1, curve_hint]`
    pub local_pos: [f32; 3],
}

/// Generate a procedural 5-segment tapered grass blade mesh (11 vertices, 9 triangles).
pub fn build_grass_blade_mesh() -> (Vec<GrassBladeVertex>, Vec<u16>) {
    let segments: u16 = 5;
    let mut vertices = Vec::with_capacity((segments as usize) * 2 + 1);
    for s in 0..segments {
        let t = (s as f32) / (segments as f32);
        vertices.push(GrassBladeVertex {
            local_pos: [-0.5, t, t * t],
        });
        vertices.push(GrassBladeVertex {
            local_pos: [0.5, t, t * t],
        });
    }
    // Pointed blade tip at t = 1.0.
    vertices.push(GrassBladeVertex {
        local_pos: [0.0, 1.0, 1.0],
    });

    let mut indices = Vec::with_capacity((segments as usize - 1) * 6 + 3);
    for s in 0..(segments - 1) {
        let b = s * 2;
        indices.extend_from_slice(&[b, b + 1, b + 2, b + 1, b + 3, b + 2]);
    }
    let tip = segments * 2;
    let last = (segments - 1) * 2;
    indices.extend_from_slice(&[last, last + 1, tip]);
    (vertices, indices)
}

/// Compute `(cols, rows, instance_count)` grid layout covering the patch bounds deterministically.
pub fn compute_grass_grid_dims(config: &GrassScatterConfig) -> (u32, u32, u32) {
    let count = config.resolved_blade_count();
    if count == 0 {
        return (0, 0, 0);
    }
    let width = (config.bounds_max[0] - config.bounds_min[0]).max(0.01);
    let depth = (config.bounds_max[2] - config.bounds_min[2]).max(0.01);
    let aspect = (width / depth).clamp(0.05, 20.0);
    let cols = ((count as f32 * aspect).sqrt().round() as u32).clamp(1, count);
    let rows = count.div_ceil(cols).max(1);
    let total = cols
        .saturating_mul(rows)
        .min(config.max_blades)
        .min(262_144);
    (cols, rows, total)
}

/// Uniform payload matching `GrassUniforms` in `grass_scatter.wgsl` (304 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct GrassUniforms {
    pub view_proj: [[f32; 4]; 4],
    pub light_view_proj: [[f32; 4]; 4],
    pub eye_time: [f32; 4],
    pub bounds_min_cols: [f32; 4],
    pub bounds_max_rows: [f32; 4],
    pub blade_params: [f32; 4],
    pub base_translucency: [f32; 4],
    pub tip_shadows: [f32; 4],
    pub wind_params: [f32; 4],
    pub lod_shadow: [f32; 4],
    pub sun_dir_amb: [f32; 4],
    pub sun_color: [f32; 4],
    pub ambient_color: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<GrassUniforms>() == 304);

/// Per-view frame inputs for procedural grass scatter rendering.
#[derive(Clone, Copy, Debug)]
pub struct GrassFrameParams {
    pub view_proj: Mat4,
    pub light_view_proj: Mat4,
    pub eye: Vec3,
    pub sun_direction: Vec3,
    pub sun_color: Vec3,
    pub ambient_color: Vec3,
    pub time_seconds: f32,
    pub shadow_enabled: bool,
    pub shadow_cascade_u_scale: f32,
}

impl GrassUniforms {
    pub fn from_config(
        config: &GrassScatterConfig,
        frame: &GrassFrameParams,
        cols: u32,
        rows: u32,
    ) -> Self {
        let sun_dir = frame.sun_direction.normalize_or(Vec3::Y);
        let wlen = (config.wind_direction[0] * config.wind_direction[0]
            + config.wind_direction[1] * config.wind_direction[1])
            .sqrt();
        let wind = if wlen.is_finite() && wlen > 1e-5 {
            [
                config.wind_direction[0] / wlen,
                config.wind_direction[1] / wlen,
            ]
        } else {
            [0.85, 0.52]
        };
        Self {
            view_proj: frame.view_proj.to_cols_array_2d(),
            light_view_proj: frame.light_view_proj.to_cols_array_2d(),
            eye_time: [
                frame.eye.x,
                frame.eye.y,
                frame.eye.z,
                if frame.time_seconds.is_finite() {
                    frame.time_seconds
                } else {
                    0.0
                },
            ],
            bounds_min_cols: [
                config.bounds_min[0],
                config.bounds_min[1],
                config.bounds_min[2],
                cols.max(1) as f32,
            ],
            bounds_max_rows: [
                config.bounds_max[0],
                config.bounds_max[1],
                config.bounds_max[2],
                rows.max(1) as f32,
            ],
            blade_params: [
                config.blade_height.clamp(0.02, 10.0),
                config.blade_width.clamp(0.005, 2.0),
                config.height_variation.clamp(0.0, 0.95),
                (config.seed & 0x00FF_FFFF) as f32,
            ],
            base_translucency: [
                config.base_color[0].clamp(0.0, 4.0),
                config.base_color[1].clamp(0.0, 4.0),
                config.base_color[2].clamp(0.0, 4.0),
                config.translucency.clamp(0.0, 4.0),
            ],
            tip_shadows: [
                config.tip_color[0].clamp(0.0, 4.0),
                config.tip_color[1].clamp(0.0, 4.0),
                config.tip_color[2].clamp(0.0, 4.0),
                if config.receive_shadows { 1.0 } else { 0.0 },
            ],
            wind_params: [
                wind[0],
                wind[1],
                config.wind_strength.clamp(0.0, 5.0),
                config.wind_speed.clamp(0.0, 20.0),
            ],
            lod_shadow: [
                config.fade_start.clamp(0.5, 2000.0),
                config
                    .fade_end
                    .max(config.fade_start + 0.5)
                    .clamp(1.0, 4000.0),
                frame.shadow_cascade_u_scale.clamp(0.25, 1.0),
                if frame.shadow_enabled { 1.0 } else { 0.0 },
            ],
            sun_dir_amb: [sun_dir.x, sun_dir.y, sun_dir.z, 1.0],
            sun_color: [
                frame.sun_color.x.max(0.0),
                frame.sun_color.y.max(0.0),
                frame.sun_color.z.max(0.0),
                1.0,
            ],
            ambient_color: [
                frame.ambient_color.x.max(0.0),
                frame.ambient_color.y.max(0.0),
                frame.ambient_color.z.max(0.0),
                1.0,
            ],
        }
    }
}

/// Telemetry & status snapshot for procedural GPU-instanced grass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GrassStats {
    pub enabled: bool,
    pub blade_instances: u32,
    pub triangles_drawn: u32,
    pub frames_rendered: u64,
}

/// GPU Procedural Grass & Foliage Scatter Renderer.
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub struct GrassRenderer {
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    shader: wgpu::ShaderModule,
    pipeline_cache: Option<wgpu::PipelineCache>,
    uniform_buffer: wgpu::Buffer,
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_count: u32,
    pipeline_ldr: wgpu::RenderPipeline,
    pipeline_hdr: Option<wgpu::RenderPipeline>,
    pipeline_srgb: wgpu::RenderPipeline,
    msaa_ldr: Option<wgpu::RenderPipeline>,
    msaa_hdr: Option<wgpu::RenderPipeline>,
    stats: GrassStats,
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
impl GrassRenderer {
    fn build_pipeline(
        device: &wgpu::Device,
        pipeline_layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        format: wgpu::TextureFormat,
        sample_count: u32,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Procedural instanced grass pipeline"),
            layout: Some(pipeline_layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_grass"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<GrassBladeVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Float32x3,
                        offset: 0,
                        shader_location: 0,
                    }],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("fs_grass"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth24Plus,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: sample_count,
                ..Default::default()
            },
            multiview_mask: None,
            cache: pipeline_cache,
        })
    }

    pub fn new(
        device: &wgpu::Device,
        hdr_supported: bool,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        use wgpu::util::DeviceExt;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Procedural grass bind group layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<GrassUniforms>() as u64,
                        ),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Procedural grass uniforms"),
            size: std::mem::size_of::<GrassUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (verts, indices) = build_grass_blade_mesh();
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Procedural grass blade vertices"),
            contents: bytemuck::cast_slice(&verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Procedural grass blade indices"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Procedural wind-animated grass shader"),
            source: wgpu::ShaderSource::Wgsl(GRASS_SCATTER_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Procedural grass pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });

        let pipeline_ldr = Self::build_pipeline(
            device,
            &pipeline_layout,
            &shader,
            wgpu::TextureFormat::Rgba8Unorm,
            1,
            pipeline_cache,
        );
        let pipeline_hdr = hdr_supported.then(|| {
            Self::build_pipeline(
                device,
                &pipeline_layout,
                &shader,
                wgpu::TextureFormat::Rgba16Float,
                1,
                pipeline_cache,
            )
        });
        let pipeline_srgb = Self::build_pipeline(
            device,
            &pipeline_layout,
            &shader,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            1,
            pipeline_cache,
        );

        Self {
            layout,
            pipeline_layout,
            shader,
            pipeline_cache: pipeline_cache.cloned(),
            uniform_buffer,
            vertex_buffer,
            index_buffer,
            index_count: indices.len() as u32,
            pipeline_ldr,
            pipeline_hdr,
            pipeline_srgb,
            msaa_ldr: None,
            msaa_hdr: None,
            stats: GrassStats::default(),
        }
    }

    pub fn stats(&self) -> GrassStats {
        self.stats
    }

    fn ensure_msaa(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) {
        if format == wgpu::TextureFormat::Rgba16Float && self.pipeline_hdr.is_some() {
            if self.msaa_hdr.is_none() {
                self.msaa_hdr = Some(Self::build_pipeline(
                    device,
                    &self.pipeline_layout,
                    &self.shader,
                    wgpu::TextureFormat::Rgba16Float,
                    4,
                    self.pipeline_cache.as_ref(),
                ));
            }
        } else if self.msaa_ldr.is_none() {
            self.msaa_ldr = Some(Self::build_pipeline(
                device,
                &self.pipeline_layout,
                &self.shader,
                wgpu::TextureFormat::Rgba8Unorm,
                4,
                self.pipeline_cache.as_ref(),
            ));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        config: &GrassScatterConfig,
        frame: &GrassFrameParams,
        color_view: &wgpu::TextureView,
        resolve_target: Option<&wgpu::TextureView>,
        depth_view: &wgpu::TextureView,
        scene_format: wgpu::TextureFormat,
        sample_count: u32,
        shadow_map_view: &wgpu::TextureView,
        shadow_sampler: &wgpu::Sampler,
    ) {
        if !config.is_active() {
            self.stats.enabled = false;
            self.stats.blade_instances = 0;
            self.stats.triangles_drawn = 0;
            return;
        }
        let (cols, rows, blade_count) = compute_grass_grid_dims(config);
        if blade_count == 0 {
            self.stats.enabled = false;
            return;
        }

        let uniforms = GrassUniforms::from_config(config, frame, cols, rows);
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        if sample_count == 4 {
            self.ensure_msaa(device, scene_format);
        }

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Procedural grass bind group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(shadow_map_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(shadow_sampler),
                },
            ],
        });

        let pipeline = if sample_count == 4 {
            match scene_format {
                wgpu::TextureFormat::Rgba16Float => self
                    .msaa_hdr
                    .as_ref()
                    .or(self.msaa_ldr.as_ref())
                    .expect("MSAA grass pipeline"),
                _ => self.msaa_ldr.as_ref().expect("MSAA grass pipeline"),
            }
        } else {
            match scene_format {
                wgpu::TextureFormat::Rgba16Float => {
                    self.pipeline_hdr.as_ref().unwrap_or(&self.pipeline_ldr)
                }
                wgpu::TextureFormat::Rgba8UnormSrgb => &self.pipeline_srgb,
                _ => &self.pipeline_ldr,
            }
        };

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Procedural GPU-instanced grass field"),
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
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint16);
            pass.draw_indexed(0..self.index_count, 0, 0..blade_count);
        }

        self.stats.enabled = true;
        self.stats.blade_instances = blade_count;
        self.stats.triangles_drawn = blade_count.saturating_mul(self.index_count / 3);
        self.stats.frames_rendered = self.stats.frames_rendered.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grass_scatter_wgsl_validates_strict_naga_and_translates_to_webgl2_glsl_es300() {
        let module = naga::front::wgsl::parse_str(GRASS_SCATTER_WGSL).unwrap_or_else(|e| {
            panic!(
                "grass_scatter.wgsl parse failed:\n{}",
                e.emit_to_string(GRASS_SCATTER_WGSL)
            )
        });
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("grass_scatter.wgsl must pass strict WebGPU validation");
        let names: Vec<&str> = module
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(names, vec!["vs_grass", "fs_grass"]);
        for entry in &module.entry_points {
            let mut out = String::new();
            let options = naga::back::glsl::Options {
                version: naga::back::glsl::Version::Embedded {
                    version: 300,
                    is_webgl: true,
                },
                writer_flags: naga::back::glsl::WriterFlags::ADJUST_COORDINATE_SPACE,
                binding_map: Default::default(),
                zero_initialize_workgroup_memory: true,
            };
            let pipeline = naga::back::glsl::PipelineOptions {
                shader_stage: entry.stage,
                entry_point: entry.name.clone(),
                multiview: None,
            };
            let mut writer = naga::back::glsl::Writer::new(
                &mut out,
                &module,
                &info,
                &options,
                &pipeline,
                naga::proc::BoundsCheckPolicies::default(),
            )
            .expect("GLSL ES 300 writer init");
            writer.write().expect("GLSL ES 300 translation");
            assert!(!out.is_empty());
        }
        assert!(include_str!("source_stamp.rs").contains("grass_scatter.wgsl"));
    }

    #[test]
    fn grass_blade_template_and_grid_dims_are_deterministic() {
        let (verts, indices) = build_grass_blade_mesh();
        assert_eq!(verts.len(), 11);
        assert_eq!(indices.len(), 27);
        let cfg = GrassScatterConfig {
            enabled: true,
            bounds_min: [-10.0, 0.0, -5.0],
            bounds_max: [10.0, 0.0, 5.0],
            density: 20.0,
            max_blades: 10_000,
            ..Default::default()
        };
        let (c1, r1, n1) = compute_grass_grid_dims(&cfg);
        let (c2, r2, n2) = compute_grass_grid_dims(&cfg);
        assert_eq!((c1, r1, n1), (c2, r2, n2));
        assert!((3500..=4200).contains(&n1));
        assert!(c1 > r1);
    }

    #[cfg(feature = "native")]
    #[test]
    fn grass_renders_non_blank_green_wind_swaying_field() {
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
                label: Some("Grass GPU test device"),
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
        let scene_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Grass test scene"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let scene_view = scene_tex.create_view(&Default::default());
        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Grass test depth"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth24Plus,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&Default::default());

        let shadow_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Grass test shadow"),
            size: wgpu::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_view = shadow_tex.create_view(&Default::default());
        {
            let mut init_enc = device.create_command_encoder(&Default::default());
            let _clear = init_enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clear shadow to 1.0"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &shadow_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            drop(_clear);
            queue.submit([init_enc.finish()]);
        }
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Grass test shadow sampler"),
            compare: Some(wgpu::CompareFunction::LessEqual),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let mut grass = GrassRenderer::new(&device, false, None);
        let eye = Vec3::new(0.0, 2.2, 6.0);
        let view = Mat4::look_at_rh(eye, Vec3::new(0.0, 0.3, 0.0), Vec3::Y);
        let proj = Mat4::perspective_rh(55.0_f32.to_radians(), 1.0, 0.1, 100.0);
        let view_proj = proj * view;

        let config = GrassScatterConfig {
            enabled: true,
            bounds_min: [-4.0, 0.0, -4.0],
            bounds_max: [4.0, 0.0, 4.0],
            density: 64.0,
            max_blades: 4096,
            blade_height: 0.9,
            blade_width: 0.16,
            wind_strength: 0.85,
            wind_speed: 2.5,
            ..Default::default()
        };

        let render_at = |grass: &mut GrassRenderer, t: f32| -> Vec<u8> {
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("clear"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &scene_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
            }
            grass.encode(
                &device,
                &queue,
                &mut encoder,
                &config,
                &GrassFrameParams {
                    view_proj,
                    light_view_proj: Mat4::IDENTITY,
                    eye,
                    sun_direction: Vec3::new(0.4, 0.85, -0.35).normalize(),
                    sun_color: Vec3::new(1.3, 1.2, 1.0),
                    ambient_color: Vec3::new(0.35, 0.42, 0.5),
                    time_seconds: t,
                    shadow_enabled: true,
                    shadow_cascade_u_scale: 1.0,
                },
                &scene_view,
                None,
                &depth_view,
                wgpu::TextureFormat::Rgba8Unorm,
                1,
                &shadow_view,
                &shadow_sampler,
            );
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("grass readback"),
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
            slice.get_mapped_range().unwrap().to_vec()
        };

        let f0 = render_at(&mut grass, 0.0);
        let f1 = render_at(&mut grass, 1.1);

        let green_pixels: usize = f0
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| {
                px[1] > px[0].saturating_add(8) && px[1] > px[2].saturating_add(8) && px[1] > 20
            })
            .count();
        assert!(grass.stats().blade_instances >= 3000);
        assert!(
            green_pixels > 400,
            "Instanced grass field must cover scene with green grass blades (green_pixels={green_pixels})"
        );
        let wind_diff: usize = f0
            .iter()
            .zip(&f1)
            .filter(|(a, b)| a.abs_diff(**b) > 6)
            .count();
        assert!(
            wind_diff > 150,
            "Wind-animated grass blades must visibly sway across time (wind_diff={wind_diff})"
        );
    }
}
