//! Procedural Animated Water Surface Renderer (WebGPU + WebGL2 GLSL ES 300 compatible).
//!
//! Renders a procedurally subdivided Gerstner-wave water plane with:
//! - 4-octave Gerstner wave displacement & analytical tangent/bitangent surface normals
//! - Micro-ripple normal detail & GGX directional sun specular
//! - Beer-Lambert depth-based color absorption reading scene packed depth (`soft_depth`)
//! - Schlick Fresnel reflection combining procedural sky/IBL + optional Hi-Z SSR texture
//! - Animated shoreline contact foam where water intersects geometry + wave crest whitecaps

use bytemuck::{Pod, Zeroable};
use engine_model::{SkySettings, WaterSurfaceConfig};
use glam::{Mat4, Vec3};

pub const WATER_WGSL: &str = include_str!("water.wgsl");

/// Procedural water grid vertex (8 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct WaterGridVertex {
    pub grid_pos: [f32; 2],
}

/// Generate a deterministic `(subdivisions x subdivisions)` grid in `[-0.5, 0.5]^2`.
pub fn build_water_grid_mesh(subdivisions: u32) -> (Vec<WaterGridVertex>, Vec<u32>) {
    let n = subdivisions.clamp(2, 256);
    let stride = n + 1;
    let mut vertices = Vec::with_capacity((stride * stride) as usize);
    let inv = 1.0 / (n as f32);
    for z in 0..=n {
        let vz = (z as f32) * inv - 0.5;
        for x in 0..=n {
            let vx = (x as f32) * inv - 0.5;
            vertices.push(WaterGridVertex { grid_pos: [vx, vz] });
        }
    }
    let mut indices = Vec::with_capacity((n * n * 6) as usize);
    for z in 0..n {
        for x in 0..n {
            let i00 = z * stride + x;
            let i10 = i00 + 1;
            let i01 = i00 + stride;
            let i11 = i01 + 1;
            indices.extend_from_slice(&[i00, i01, i10, i10, i01, i11]);
        }
    }
    (vertices, indices)
}

/// Uniform payload matching `WaterUniforms` in `water.wgsl` (336 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct WaterUniforms {
    pub view_proj: [[f32; 4]; 4],
    pub inv_view_proj: [[f32; 4]; 4],
    pub eye_time: [f32; 4],
    pub center_foam_depth: [f32; 4],
    pub size_wave: [f32; 4],
    pub wave_motion: [f32; 4],
    pub shallow_foam: [f32; 4],
    pub deep_fresnel: [f32; 4],
    pub absorption_refl: [f32; 4],
    pub foam_ssr: [f32; 4],
    pub sun_dir_rough: [f32; 4],
    pub sun_color_ssr: [f32; 4],
    pub sky_zenith: [f32; 4],
    pub sky_horizon: [f32; 4],
    pub sky_ground: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<WaterUniforms>() == 336);

/// Per-view frame inputs for procedural water rendering.
#[derive(Clone, Copy, Debug)]
pub struct WaterFrameParams<'a> {
    pub view_proj: Mat4,
    pub eye: Vec3,
    pub sun_direction: Vec3,
    pub sun_color: Vec3,
    pub sky: &'a SkySettings,
    pub time_seconds: f32,
    pub ssr_available: bool,
}

impl WaterUniforms {
    pub fn from_config(config: &WaterSurfaceConfig, frame: &WaterFrameParams<'_>) -> Self {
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
            [0.8, 0.6]
        };
        let sky = frame.sky;
        Self {
            view_proj: frame.view_proj.to_cols_array_2d(),
            inv_view_proj: frame.view_proj.inverse().to_cols_array_2d(),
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
            center_foam_depth: [
                config.center[0],
                config.center[1],
                config.center[2],
                config.foam_depth.clamp(0.0, 20.0),
            ],
            size_wave: [
                config.size[0].clamp(0.1, 20000.0),
                config.size[1].clamp(0.1, 20000.0),
                config.wave_amplitude.clamp(0.0, 10.0),
                config.wave_frequency.clamp(0.01, 20.0),
            ],
            wave_motion: [
                config.wave_speed.clamp(0.0, 20.0),
                config.wave_steepness.clamp(0.0, 1.0),
                wind[0],
                wind[1],
            ],
            shallow_foam: [
                config.shallow_color[0].clamp(0.0, 4.0),
                config.shallow_color[1].clamp(0.0, 4.0),
                config.shallow_color[2].clamp(0.0, 4.0),
                config.foam_intensity.clamp(0.0, 4.0),
            ],
            deep_fresnel: [
                config.deep_color[0].clamp(0.0, 4.0),
                config.deep_color[1].clamp(0.0, 4.0),
                config.deep_color[2].clamp(0.0, 4.0),
                config.fresnel_bias.clamp(0.0, 1.0),
            ],
            absorption_refl: [
                config.absorption[0].clamp(0.0, 20.0),
                config.absorption[1].clamp(0.0, 20.0),
                config.absorption[2].clamp(0.0, 20.0),
                config.reflection_strength.clamp(0.0, 4.0),
            ],
            foam_ssr: [
                config.foam_color[0].clamp(0.0, 4.0),
                config.foam_color[1].clamp(0.0, 4.0),
                config.foam_color[2].clamp(0.0, 4.0),
                config.ssr_blend.clamp(0.0, 1.0),
            ],
            sun_dir_rough: [
                sun_dir.x,
                sun_dir.y,
                sun_dir.z,
                config.roughness.clamp(0.01, 1.0),
            ],
            sun_color_ssr: [
                frame.sun_color.x.max(0.0),
                frame.sun_color.y.max(0.0),
                frame.sun_color.z.max(0.0),
                if frame.ssr_available { 1.0 } else { 0.0 },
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
        }
    }
}

/// Telemetry & status snapshot for procedural water rendering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WaterStats {
    pub enabled: bool,
    pub subdivisions: u32,
    pub triangles: u32,
    pub frames_rendered: u64,
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
struct CachedWaterMesh {
    subdivisions: u32,
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_count: u32,
}

/// GPU Procedural Water Surface Renderer.
/// Lazily generates its subdivided grid mesh only when water is active.
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub struct WaterRenderer {
    layout: wgpu::BindGroupLayout,
    uniform_buffer: wgpu::Buffer,
    linear_sampler: wgpu::Sampler,
    pipeline_ldr: wgpu::RenderPipeline,
    pipeline_hdr: Option<wgpu::RenderPipeline>,
    pipeline_srgb: wgpu::RenderPipeline,
    mesh: Option<CachedWaterMesh>,
    stats: WaterStats,
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
impl WaterRenderer {
    fn build_pipeline(
        device: &wgpu::Device,
        pipeline_layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        format: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Procedural Gerstner water pipeline"),
            layout: Some(pipeline_layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_water"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<WaterGridVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Float32x2,
                        offset: 0,
                        shader_location: 0,
                    }],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("fs_water"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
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
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: pipeline_cache,
        })
    }

    pub fn new(
        device: &wgpu::Device,
        hdr_supported: bool,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Procedural water bind group layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<WaterUniforms>() as u64,
                        ),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Procedural water uniforms"),
            size: std::mem::size_of::<WaterUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Water SSR linear sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Procedural Gerstner water shader"),
            source: wgpu::ShaderSource::Wgsl(WATER_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Procedural water pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });

        let pipeline_ldr = Self::build_pipeline(
            device,
            &pipeline_layout,
            &shader,
            wgpu::TextureFormat::Rgba8Unorm,
            pipeline_cache,
        );
        let pipeline_hdr = hdr_supported.then(|| {
            Self::build_pipeline(
                device,
                &pipeline_layout,
                &shader,
                wgpu::TextureFormat::Rgba16Float,
                pipeline_cache,
            )
        });
        let pipeline_srgb = Self::build_pipeline(
            device,
            &pipeline_layout,
            &shader,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            pipeline_cache,
        );

        Self {
            layout,
            uniform_buffer,
            linear_sampler,
            pipeline_ldr,
            pipeline_hdr,
            pipeline_srgb,
            mesh: None,
            stats: WaterStats::default(),
        }
    }

    pub fn stats(&self) -> WaterStats {
        self.stats
    }

    fn ensure_mesh(&mut self, device: &wgpu::Device, subdivisions: u32) -> &CachedWaterMesh {
        use wgpu::util::DeviceExt;
        let clamped = subdivisions.clamp(2, 256);
        let needs_rebuild = self.mesh.as_ref().is_none_or(|m| m.subdivisions != clamped);
        if needs_rebuild {
            let (verts, indices) = build_water_grid_mesh(clamped);
            let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Procedural water grid vertices"),
                contents: bytemuck::cast_slice(&verts),
                usage: wgpu::BufferUsages::VERTEX,
            });
            let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Procedural water grid indices"),
                contents: bytemuck::cast_slice(&indices),
                usage: wgpu::BufferUsages::INDEX,
            });
            self.mesh = Some(CachedWaterMesh {
                subdivisions: clamped,
                vertex_buffer,
                index_buffer,
                index_count: indices.len() as u32,
            });
        }
        self.mesh.as_ref().expect("water mesh cached")
    }

    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        config: &WaterSurfaceConfig,
        frame: &WaterFrameParams<'_>,
        scene_view: &wgpu::TextureView,
        depth_view: &wgpu::TextureView,
        scene_format: wgpu::TextureFormat,
        soft_depth_view: &wgpu::TextureView,
        ssr_view: &wgpu::TextureView,
    ) {
        if !config.is_active() {
            self.stats.enabled = false;
            return;
        }
        let uniforms = WaterUniforms::from_config(config, frame);
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        let _ = self.ensure_mesh(device, config.subdivisions);
        let mesh = self.mesh.as_ref().expect("water mesh");

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Procedural water bind group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(soft_depth_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(ssr_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                },
            ],
        });

        let pipeline = match scene_format {
            wgpu::TextureFormat::Rgba16Float => {
                self.pipeline_hdr.as_ref().unwrap_or(&self.pipeline_ldr)
            }
            wgpu::TextureFormat::Rgba8UnormSrgb => &self.pipeline_srgb,
            _ => &self.pipeline_ldr,
        };

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Procedural Gerstner water surface"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: scene_view,
                    depth_slice: None,
                    resolve_target: None,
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
            pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
            pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.index_count, 0, 0..1);
        }

        self.stats.enabled = true;
        self.stats.subdivisions = mesh.subdivisions;
        self.stats.triangles = mesh.index_count / 3;
        self.stats.frames_rendered = self.stats.frames_rendered.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn water_wgsl_validates_strict_naga_and_translates_to_webgl2_glsl_es300() {
        let module = naga::front::wgsl::parse_str(WATER_WGSL).unwrap_or_else(|e| {
            panic!("water.wgsl parse failed:\n{}", e.emit_to_string(WATER_WGSL))
        });
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("water.wgsl must pass strict WebGPU validation");
        let names: Vec<&str> = module
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(names, vec!["vs_water", "fs_water"]);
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
        assert!(include_str!("source_stamp.rs").contains("water.wgsl"));
    }

    #[test]
    fn water_grid_mesh_has_expected_counts_and_bounds() {
        let (verts, idx) = build_water_grid_mesh(8);
        assert_eq!(verts.len(), 81);
        assert_eq!(idx.len(), 8 * 8 * 6);
        assert_eq!(verts[0].grid_pos, [-0.5, -0.5]);
        assert_eq!(verts[80].grid_pos, [0.5, 0.5]);
    }

    #[cfg(feature = "native")]
    #[test]
    fn water_renders_depth_absorption_shoreline_foam_and_wave_animation() {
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
                label: Some("Water GPU test device"),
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
        let eye = Vec3::new(0.0, 5.0, 9.0);
        let view = Mat4::look_at_rh(eye, Vec3::new(0.0, 0.0, 0.0), Vec3::Y);
        let proj = Mat4::perspective_rh(55.0_f32.to_radians(), 1.0, 0.1, 100.0);
        let view_proj = proj * view;
        let inv_vp = view_proj.inverse();

        // Sloped seabed: shallow on the left (x < 0 -> y = -0.15 -> shoreline contact foam!),
        // deep on the right (x > 0 -> y = -6.0 -> deep Beer-Lambert blue!).
        let mut soft_depth_rgba = vec![255u8; (w * h * 4) as usize];
        for py in 0..h {
            for px in 0..w {
                let u = (px as f32 + 0.5) / w as f32;
                let v = (py as f32 + 0.5) / h as f32;
                let ndc = [u * 2.0 - 1.0, 1.0 - v * 2.0];
                let p_near = inv_vp.project_point3(Vec3::new(ndc[0], ndc[1], 0.0));
                let p_far = inv_vp.project_point3(Vec3::new(ndc[0], ndc[1], 1.0));
                let dir = (p_far - p_near).normalize();
                if dir.y < -1e-4 {
                    // Approximate x at y=0 to decide sloped bed height.
                    let t0 = -eye.y / dir.y;
                    let x0 = (eye + dir * t0).x;
                    let bed_y = if x0 < -1.0 {
                        -0.12
                    } else if x0 > 1.0 {
                        -6.5
                    } else {
                        -0.12 - ((x0 + 1.0) * 0.5) * 6.38
                    };
                    let t = (bed_y - eye.y) / dir.y;
                    if t > 0.1 {
                        let p = eye + dir * t;
                        let clip = view_proj * p.extend(1.0);
                        let d = (clip.z / clip.w).clamp(0.0, 1.0);
                        let packed = (d * 16_777_215.0) as u32;
                        let idx = (py * w + px) as usize * 4;
                        soft_depth_rgba[idx] = ((packed >> 16) & 255) as u8;
                        soft_depth_rgba[idx + 1] = ((packed >> 8) & 255) as u8;
                        soft_depth_rgba[idx + 2] = (packed & 255) as u8;
                        soft_depth_rgba[idx + 3] = 255;
                    }
                }
            }
        }

        let scene_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Water test scene"),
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
            label: Some("Water test depth"),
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

        let soft_depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Water test soft_depth"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            soft_depth_tex.as_image_copy(),
            &soft_depth_rgba,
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
        let soft_depth_view = soft_depth_tex.create_view(&Default::default());

        let dummy_ssr = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Water test dummy SSR"),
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
        let dummy_ssr_view = dummy_ssr.create_view(&Default::default());

        let mut water = WaterRenderer::new(&device, false, None);
        let config = WaterSurfaceConfig {
            enabled: true,
            center: [0.0, 0.0, 0.0],
            size: [24.0, 24.0],
            subdivisions: 32,
            wave_amplitude: 0.25,
            wave_frequency: 0.6,
            wave_speed: 2.0,
            foam_depth: 0.9,
            foam_intensity: 1.2,
            ..Default::default()
        };
        let sky = SkySettings::default();

        let render_at_time = |water: &mut WaterRenderer, t: f32| -> Vec<u8> {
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
            water.encode(
                &device,
                &queue,
                &mut encoder,
                &config,
                &WaterFrameParams {
                    view_proj,
                    eye,
                    sun_direction: Vec3::new(0.4, 0.8, 0.3).normalize(),
                    sun_color: Vec3::new(1.2, 1.1, 0.95),
                    sky: &sky,
                    time_seconds: t,
                    ssr_available: false,
                },
                &scene_view,
                &depth_view,
                wgpu::TextureFormat::Rgba8Unorm,
                &soft_depth_view,
                &dummy_ssr_view,
            );
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("water readback"),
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

        let frame_t0 = render_at_time(&mut water, 0.0);
        let frame_t1 = render_at_time(&mut water, 1.5);

        // Shallow shoreline (left) must be brighter/foamier than deep water (right).
        let mut shallow_luma = 0u64;
        let mut deep_luma = 0u64;
        for py in 24..56 {
            for px in 4..20 {
                let idx = (py * w + px) as usize * 4;
                shallow_luma += u64::from(frame_t0[idx])
                    + u64::from(frame_t0[idx + 1])
                    + u64::from(frame_t0[idx + 2]);
            }
            for px in 44..60 {
                let idx = (py * w + px) as usize * 4;
                deep_luma += u64::from(frame_t0[idx])
                    + u64::from(frame_t0[idx + 1])
                    + u64::from(frame_t0[idx + 2]);
            }
        }
        assert!(
            shallow_luma > deep_luma + 5000,
            "Shallow water + shoreline foam ({shallow_luma}) must be visibly brighter than deep Beer-Lambert water ({deep_luma})"
        );
        // Gerstner waves & foam must animate visibly across time.
        let diff_bytes: usize = frame_t0
            .iter()
            .zip(&frame_t1)
            .filter(|(a, b)| a.abs_diff(**b) > 4)
            .count();
        assert!(
            diff_bytes > 400,
            "Animated Gerstner water must produce visibly distinct output across time (diff_bytes={diff_bytes})"
        );
    }
}
