//! Portable procedural 3D sky dome pass rendered at far depth (`z = 1.0`).
use super::post::Accumulation;
use bytemuck::{Pod, Zeroable};
use engine_model::SkySettings;
use glam::{Mat4, Vec3};
use std::cell::Cell;

/// Mirrors `SkyUniforms` in `sky.wgsl` (160 bytes).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SkyUniforms {
    inv_view_projection: [[f32; 4]; 4],
    eye_sun_cos: [f32; 4],
    sun_dir_intensity: [f32; 4],
    zenith: [f32; 4],
    horizon: [f32; 4],
    ground: [f32; 4],
    clouds: [f32; 4],
}
const SKY_UNIFORM_WORDS: usize = std::mem::size_of::<SkyUniforms>() / 4;

pub(super) struct SkyParams<'a> {
    pub sky: &'a SkySettings,
    pub light_direction: Vec3,
    pub light_color: Vec3,
    pub fog_sun_scatter: f32,
    pub view_projection: Mat4,
    pub eye: Vec3,
    pub time_seconds: f32,
}

impl SkyUniforms {
    fn new(params: &SkyParams<'_>) -> Self {
        let sky = params.sky;
        let sun_dir = params.light_direction.normalize_or(Vec3::Y);
        let sun_cos = if sky.sun_disc_size > 0.0 {
            sky.sun_disc_size.to_radians().cos()
        } else {
            1.0
        };
        let scatter = params.fog_sun_scatter.max(0.0);
        let scatter_rgb = if scatter > 0.0 {
            let r = params.light_color.x.max(0.0);
            let g = params.light_color.y.max(0.0);
            let b = params.light_color.z.max(0.0);
            let peak = r.max(g).max(b);
            let tint = if peak > 1e-5 {
                [r / peak, g / peak, b / peak]
            } else {
                [1.0, 0.92, 0.78]
            };
            [tint[0] * scatter, tint[1] * scatter, tint[2] * scatter]
        } else {
            [0.0, 0.0, 0.0]
        };
        let cloud_coverage = sky.cloud_coverage.clamp(0.0, 1.0);
        let star_intensity = sky.star_intensity.clamp(0.0, 4.0);
        let clouds = if cloud_coverage > 0.0 {
            let cloud_density = sky.cloud_density.clamp(0.0, 2.0);
            let drift_phase = if sky.cloud_speed > 0.0 && params.time_seconds.is_finite() {
                params.time_seconds * sky.cloud_speed
            } else {
                0.0
            };
            [cloud_coverage, cloud_density, drift_phase, star_intensity]
        } else {
            [0.0, 0.0, 0.0, star_intensity]
        };
        Self {
            inv_view_projection: params.view_projection.inverse().to_cols_array_2d(),
            eye_sun_cos: [params.eye.x, params.eye.y, params.eye.z, sun_cos],
            sun_dir_intensity: [sun_dir.x, sun_dir.y, sun_dir.z, sky.sun_disc_intensity],
            zenith: [
                sky.zenith_color[0],
                sky.zenith_color[1],
                sky.zenith_color[2],
                scatter_rgb[0],
            ],
            horizon: [
                sky.horizon_color[0],
                sky.horizon_color[1],
                sky.horizon_color[2],
                scatter_rgb[1],
            ],
            ground: [
                sky.ground_color[0],
                sky.ground_color[1],
                sky.ground_color[2],
                scatter_rgb[2],
            ],
            clouds,
        }
    }
}

pub(super) struct Sky {
    buffer: wgpu::Buffer,
    group: wgpu::BindGroup,
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    pipeline_cache: Option<wgpu::PipelineCache>,
    ldr: wgpu::RenderPipeline,
    hdr: Option<wgpu::RenderPipeline>,
    srgb: wgpu::RenderPipeline,
    msaa_ldr: Option<wgpu::RenderPipeline>,
    msaa_hdr: Option<wgpu::RenderPipeline>,
    last_uniforms: Cell<Option<[u32; SKY_UNIFORM_WORDS]>>,
}

impl Sky {
    fn build_pipeline(
        device: &wgpu::Device,
        pipeline_layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        format: wgpu::TextureFormat,
        sample_count: u32,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Procedural 3D sky dome"),
            layout: Some(pipeline_layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("sky_vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("sky_fragment"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth24Plus,
                depth_write_enabled: Some(false),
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
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Procedural sky uniforms"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(
                        std::mem::size_of::<SkyUniforms>() as u64
                    ),
                },
                count: None,
            }],
        });
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Procedural sky settings"),
            size: std::mem::size_of::<SkyUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Procedural sky binding"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Procedural 3D sky dome"),
            source: wgpu::ShaderSource::Wgsl(include_str!("sky.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Procedural sky pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let make = |format| {
            Self::build_pipeline(device, &pipeline_layout, &shader, format, 1, pipeline_cache)
        };
        let ldr = make(wgpu::TextureFormat::Rgba8Unorm);
        let hdr = hdr_supported.then(|| make(wgpu::TextureFormat::Rgba16Float));
        let srgb = make(wgpu::TextureFormat::Rgba8UnormSrgb);
        Self {
            buffer,
            group,
            shader,
            pipeline_layout,
            pipeline_cache: pipeline_cache.cloned(),
            ldr,
            hdr,
            srgb,
            msaa_ldr: None,
            msaa_hdr: None,
            last_uniforms: Cell::new(None),
        }
    }

    pub fn set_pipeline_cache(&mut self, cache: Option<wgpu::PipelineCache>) {
        self.pipeline_cache = cache;
    }

    pub fn ensure_msaa(&mut self, device: &wgpu::Device, accumulation: Accumulation) -> u32 {
        match accumulation {
            Accumulation::Rgba16Float if self.hdr.is_some() => {
                if self.msaa_hdr.is_some() {
                    return 0;
                }
                self.msaa_hdr = Some(Self::build_pipeline(
                    device,
                    &self.pipeline_layout,
                    &self.shader,
                    wgpu::TextureFormat::Rgba16Float,
                    4,
                    self.pipeline_cache.as_ref(),
                ));
                1
            }
            Accumulation::Rgba8Unorm | Accumulation::Rgba16Float => {
                if self.msaa_ldr.is_some() {
                    return 0;
                }
                self.msaa_ldr = Some(Self::build_pipeline(
                    device,
                    &self.pipeline_layout,
                    &self.shader,
                    wgpu::TextureFormat::Rgba8Unorm,
                    4,
                    self.pipeline_cache.as_ref(),
                ));
                1
            }
            Accumulation::Rgba8UnormSrgb => 0,
        }
    }

    pub fn would_upload(&self, params: &SkyParams<'_>) -> bool {
        let uniforms = SkyUniforms::new(params);
        let bits: [u32; SKY_UNIFORM_WORDS] = bytemuck::cast(uniforms);
        self.last_uniforms.get() != Some(bits)
    }

    pub fn upload(&self, queue: &wgpu::Queue, params: &SkyParams<'_>) {
        let uniforms = SkyUniforms::new(params);
        let bits: [u32; SKY_UNIFORM_WORDS] = bytemuck::cast(uniforms);
        if self.last_uniforms.get() != Some(bits) {
            self.last_uniforms.set(Some(bits));
            queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&uniforms));
        }
    }

    pub fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        accumulation: Accumulation,
        sample_count: u32,
    ) {
        let pipeline = if sample_count == 4 {
            match accumulation {
                Accumulation::Rgba16Float => self
                    .msaa_hdr
                    .as_ref()
                    .or(self.msaa_ldr.as_ref())
                    .expect("MSAA sky pipeline prepared before drawing"),
                Accumulation::Rgba8Unorm => self
                    .msaa_ldr
                    .as_ref()
                    .expect("MSAA sky pipeline prepared before drawing"),
                Accumulation::Rgba8UnormSrgb => &self.srgb,
            }
        } else {
            match accumulation {
                Accumulation::Rgba16Float => self.hdr.as_ref().unwrap_or(&self.ldr),
                Accumulation::Rgba8UnormSrgb => &self.srgb,
                Accumulation::Rgba8Unorm => &self.ldr,
            }
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.draw(0..3, 0..1);
    }
}
