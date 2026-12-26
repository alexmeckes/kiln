//! Volumetric Fog & Directional God-Rays pass with WebGL2 analytical height-fog fallback.
//!
//! Native/WebGPU path:
//! 1. Half-resolution raymarched volumetric scattering (`fs_volumetric_raymarch`) sampling
//!    scene packed depth (`soft_depth`) + directional shadow map + Henyey-Greenstein phase +
//!    exponential height-density falloff + IGN jittering + temporal reprojection.
//! 2. Depth-aware bilateral smoothing (`fs_volumetric_bilateral`).
//! 3. Bilinear premultiplied transmittance composite (`fs_volumetric_composite`) into HDR
//!    scene color before tone mapping (`out = in_scatter + scene * transmittance`).
//!
//! WebGL2 path:
//! - Clean analytical exponential height-fog + Henyey-Greenstein sun-scatter pass
//!   (`fs_analytical_height_fog`), 100% GLSL ES 300 safe.

use bytemuck::{Pod, Zeroable};
use engine_model::VolumetricFogConfig;
use glam::{Mat4, Vec3};

pub const VOLUMETRIC_FOG_WGSL: &str = include_str!("volumetric_fog.wgsl");

/// Uniform payload matching `VolumetricFogUniforms` in `volumetric_fog.wgsl` (288 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct VolumetricFogUniforms {
    pub inv_view_proj: [[f32; 4]; 4],
    pub light_view_proj: [[f32; 4]; 4],
    pub prev_view_proj: [[f32; 4]; 4],
    pub eye_phase: [f32; 4],
    pub sun_dir_g: [f32; 4],
    pub sun_color_scatter: [f32; 4],
    pub fog_color_density: [f32; 4],
    pub height_dist: [f32; 4],
    pub params: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<VolumetricFogUniforms>() == 288);

/// Frame inputs supplied when recording the volumetric fog pass.
#[derive(Clone, Copy, Debug)]
pub struct VolumetricFogFrameParams {
    pub view_proj: Mat4,
    pub light_view_proj: Mat4,
    pub eye: Vec3,
    pub sun_direction: Vec3,
    pub sun_color: Vec3,
    pub shadow_enabled: bool,
    pub shadow_cascade_u_scale: f32,
}

impl VolumetricFogUniforms {
    pub fn from_config(
        config: &VolumetricFogConfig,
        frame: &VolumetricFogFrameParams,
        prev_view_proj: Mat4,
        frame_index: u32,
        has_history: bool,
    ) -> Self {
        let sun_dir = frame.sun_direction.normalize_or(Vec3::Y);
        let sun_tinted = [
            frame.sun_color.x.max(0.0) * config.sun_tint[0].max(0.0),
            frame.sun_color.y.max(0.0) * config.sun_tint[1].max(0.0),
            frame.sun_color.z.max(0.0) * config.sun_tint[2].max(0.0),
        ];
        let phase = ((frame_index % 64) as f32) * 0.618_034;
        Self {
            inv_view_proj: frame.view_proj.inverse().to_cols_array_2d(),
            light_view_proj: frame.light_view_proj.to_cols_array_2d(),
            prev_view_proj: prev_view_proj.to_cols_array_2d(),
            eye_phase: [frame.eye.x, frame.eye.y, frame.eye.z, phase],
            sun_dir_g: [
                sun_dir.x,
                sun_dir.y,
                sun_dir.z,
                config.anisotropy.clamp(-0.95, 0.95),
            ],
            sun_color_scatter: [
                sun_tinted[0],
                sun_tinted[1],
                sun_tinted[2],
                config.scattering.clamp(0.0, 10.0),
            ],
            fog_color_density: [
                config.color[0].clamp(0.0, 4.0),
                config.color[1].clamp(0.0, 4.0),
                config.color[2].clamp(0.0, 4.0),
                config.density.clamp(0.0, 2.0),
            ],
            height_dist: [
                config.base_height,
                config.height_falloff.clamp(0.0, 4.0),
                config.max_distance.clamp(1.0, 2000.0),
                config.steps.clamp(8, 64) as f32,
            ],
            params: [
                config.temporal_blend.clamp(0.0, 0.95),
                if frame.shadow_enabled { 1.0 } else { 0.0 },
                frame.shadow_cascade_u_scale.clamp(0.25, 1.0),
                if has_history { 1.0 } else { 0.0 },
            ],
        }
    }
}

/// Telemetry & state snapshot for volumetric fog rendering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VolumetricFogStats {
    pub enabled: bool,
    pub raymarch_supported: bool,
    pub last_used_raymarch: bool,
    pub last_used_analytical_fallback: bool,
    pub frames_rendered: u64,
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
struct HalfResTargets {
    half_size: [u32; 2],
    format: wgpu::TextureFormat,
    _raw_tex: wgpu::Texture,
    raw_view: wgpu::TextureView,
    _smooth_tex: wgpu::Texture,
    smooth_view: wgpu::TextureView,
    _history_tex: wgpu::Texture,
    history_view: wgpu::TextureView,
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
impl HalfResTargets {
    fn new(device: &wgpu::Device, full_size: [u32; 2], format: wgpu::TextureFormat) -> Self {
        let half_size = [
            full_size[0].div_ceil(2).max(1),
            full_size[1].div_ceil(2).max(1),
        ];
        let make_tex = |label: &str| {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: half_size[0],
                    height: half_size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = tex.create_view(&Default::default());
            (tex, view)
        };
        let (_raw_tex, raw_view) = make_tex("Volumetric fog half-res raw");
        let (_smooth_tex, smooth_view) = make_tex("Volumetric fog half-res smoothed");
        let (_history_tex, history_view) = make_tex("Volumetric fog half-res temporal history");
        Self {
            half_size,
            format,
            _raw_tex,
            raw_view,
            _smooth_tex,
            smooth_view,
            _history_tex,
            history_view,
        }
    }
}

/// GPU volumetric fog & directional god-rays renderer.
/// Lazily allocates half-res targets on first enabled frame (zero overhead when disabled).
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub struct VolumetricFogRenderer {
    layout: wgpu::BindGroupLayout,
    uniform_buffer: wgpu::Buffer,
    linear_sampler: wgpu::Sampler,
    raymarch_ldr: wgpu::RenderPipeline,
    raymarch_hdr: Option<wgpu::RenderPipeline>,
    bilateral_ldr: wgpu::RenderPipeline,
    bilateral_hdr: Option<wgpu::RenderPipeline>,
    composite_ldr: wgpu::RenderPipeline,
    composite_hdr: Option<wgpu::RenderPipeline>,
    composite_srgb: wgpu::RenderPipeline,
    analytical_ldr: wgpu::RenderPipeline,
    analytical_hdr: Option<wgpu::RenderPipeline>,
    analytical_srgb: wgpu::RenderPipeline,
    targets: Option<HalfResTargets>,
    _dummy_aux: wgpu::Texture,
    dummy_aux_view: wgpu::TextureView,
    raymarch_supported: bool,
    force_analytical_fallback: bool,
    prev_view_proj: Mat4,
    has_history: bool,
    frame_index: u32,
    stats: VolumetricFogStats,
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
impl VolumetricFogRenderer {
    fn transmittance_blend() -> wgpu::BlendState {
        // out.rgb = src.rgb * 1.0 + dst.rgb * src.a (in_scatter + scene * transmittance)
        wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::SrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        }
    }

    fn build_pipeline(
        device: &wgpu::Device,
        pipeline_layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        entry_point: &str,
        format: wgpu::TextureFormat,
        blend: Option<wgpu::BlendState>,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(entry_point),
            layout: Some(pipeline_layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_volumetric"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend,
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
        raymarch_supported: bool,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Volumetric fog bind group layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<
                            VolumetricFogUniforms,
                        >() as u64),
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
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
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
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Volumetric fog uniforms"),
            size: std::mem::size_of::<VolumetricFogUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Volumetric fog linear clamp sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Volumetric fog & god-rays shader"),
            source: wgpu::ShaderSource::Wgsl(VOLUMETRIC_FOG_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Volumetric fog pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });

        let blend = Some(Self::transmittance_blend());
        let raymarch_ldr = Self::build_pipeline(
            device,
            &pipeline_layout,
            &shader,
            "fs_volumetric_raymarch",
            wgpu::TextureFormat::Rgba8Unorm,
            None,
            pipeline_cache,
        );
        let raymarch_hdr = hdr_supported.then(|| {
            Self::build_pipeline(
                device,
                &pipeline_layout,
                &shader,
                "fs_volumetric_raymarch",
                wgpu::TextureFormat::Rgba16Float,
                None,
                pipeline_cache,
            )
        });
        let bilateral_ldr = Self::build_pipeline(
            device,
            &pipeline_layout,
            &shader,
            "fs_volumetric_bilateral",
            wgpu::TextureFormat::Rgba8Unorm,
            None,
            pipeline_cache,
        );
        let bilateral_hdr = hdr_supported.then(|| {
            Self::build_pipeline(
                device,
                &pipeline_layout,
                &shader,
                "fs_volumetric_bilateral",
                wgpu::TextureFormat::Rgba16Float,
                None,
                pipeline_cache,
            )
        });
        let composite_ldr = Self::build_pipeline(
            device,
            &pipeline_layout,
            &shader,
            "fs_volumetric_composite",
            wgpu::TextureFormat::Rgba8Unorm,
            blend,
            pipeline_cache,
        );
        let composite_hdr = hdr_supported.then(|| {
            Self::build_pipeline(
                device,
                &pipeline_layout,
                &shader,
                "fs_volumetric_composite",
                wgpu::TextureFormat::Rgba16Float,
                blend,
                pipeline_cache,
            )
        });
        let composite_srgb = Self::build_pipeline(
            device,
            &pipeline_layout,
            &shader,
            "fs_volumetric_composite",
            wgpu::TextureFormat::Rgba8UnormSrgb,
            blend,
            pipeline_cache,
        );
        let analytical_ldr = Self::build_pipeline(
            device,
            &pipeline_layout,
            &shader,
            "fs_analytical_height_fog",
            wgpu::TextureFormat::Rgba8Unorm,
            blend,
            pipeline_cache,
        );
        let analytical_hdr = hdr_supported.then(|| {
            Self::build_pipeline(
                device,
                &pipeline_layout,
                &shader,
                "fs_analytical_height_fog",
                wgpu::TextureFormat::Rgba16Float,
                blend,
                pipeline_cache,
            )
        });
        let analytical_srgb = Self::build_pipeline(
            device,
            &pipeline_layout,
            &shader,
            "fs_analytical_height_fog",
            wgpu::TextureFormat::Rgba8UnormSrgb,
            blend,
            pipeline_cache,
        );

        let dummy_aux = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Volumetric fog 1x1 dummy aux"),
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
        let dummy_aux_view = dummy_aux.create_view(&Default::default());

        Self {
            layout,
            uniform_buffer,
            linear_sampler,
            raymarch_ldr,
            raymarch_hdr,
            bilateral_ldr,
            bilateral_hdr,
            composite_ldr,
            composite_hdr,
            composite_srgb,
            analytical_ldr,
            analytical_hdr,
            analytical_srgb,
            targets: None,
            _dummy_aux: dummy_aux,
            dummy_aux_view,
            raymarch_supported,
            force_analytical_fallback: false,
            prev_view_proj: Mat4::IDENTITY,
            has_history: false,
            frame_index: 0,
            stats: VolumetricFogStats {
                raymarch_supported,
                ..Default::default()
            },
        }
    }

    pub fn set_force_analytical_fallback(&mut self, force: bool) {
        self.force_analytical_fallback = force;
        self.has_history = false;
    }

    pub fn reset_history(&mut self) {
        self.has_history = false;
    }

    pub fn stats(&self) -> VolumetricFogStats {
        self.stats
    }

    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        config: &VolumetricFogConfig,
        frame: &VolumetricFogFrameParams,
        scene_view: &wgpu::TextureView,
        scene_format: wgpu::TextureFormat,
        scene_size: [u32; 2],
        soft_depth_view: &wgpu::TextureView,
        shadow_map_view: &wgpu::TextureView,
        shadow_sampler: &wgpu::Sampler,
    ) {
        if !config.is_active() || scene_size[0] == 0 || scene_size[1] == 0 {
            self.stats.enabled = false;
            self.stats.last_used_raymarch = false;
            self.stats.last_used_analytical_fallback = false;
            return;
        }
        self.stats.enabled = true;

        let use_raymarch = self.raymarch_supported && !self.force_analytical_fallback;
        let is_hdr =
            scene_format == wgpu::TextureFormat::Rgba16Float && self.raymarch_hdr.is_some();
        let half_format = if is_hdr {
            wgpu::TextureFormat::Rgba16Float
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };

        let uniforms = VolumetricFogUniforms::from_config(
            config,
            frame,
            self.prev_view_proj,
            self.frame_index,
            use_raymarch && self.has_history,
        );
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        let make_bg = |aux_view: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Volumetric fog pass bind group"),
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
                        resource: wgpu::BindingResource::TextureView(shadow_map_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(shadow_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(aux_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                    },
                ],
            })
        };

        if !use_raymarch {
            let bg = make_bg(&self.dummy_aux_view);
            let pipeline = match scene_format {
                wgpu::TextureFormat::Rgba16Float => {
                    self.analytical_hdr.as_ref().unwrap_or(&self.analytical_ldr)
                }
                wgpu::TextureFormat::Rgba8UnormSrgb => &self.analytical_srgb,
                _ => &self.analytical_ldr,
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Analytical height fog fallback"),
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
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..3, 0..1);
            self.stats.last_used_raymarch = false;
            self.stats.last_used_analytical_fallback = true;
            self.stats.frames_rendered = self.stats.frames_rendered.saturating_add(1);
            self.prev_view_proj = frame.view_proj;
            self.frame_index = self.frame_index.wrapping_add(1);
            return;
        }

        let target_half = [
            scene_size[0].div_ceil(2).max(1),
            scene_size[1].div_ceil(2).max(1),
        ];
        let needs_alloc = self
            .targets
            .as_ref()
            .is_none_or(|t| t.half_size != target_half || t.format != half_format);
        if needs_alloc {
            self.targets = Some(HalfResTargets::new(device, scene_size, half_format));
            self.has_history = false;
        }
        let targets = self.targets.as_ref().expect("volumetric half-res targets");

        // 1. Half-resolution raymarch pass (reads temporal history from history_view).
        let raymarch_bg = make_bg(&targets.history_view);
        let raymarch_pipe = if is_hdr {
            self.raymarch_hdr.as_ref().unwrap_or(&self.raymarch_ldr)
        } else {
            &self.raymarch_ldr
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Volumetric fog half-res raymarch"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.raw_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(raymarch_pipe);
            pass.set_bind_group(0, &raymarch_bg, &[]);
            pass.draw(0..3, 0..1);
        }

        // Copy raw half-res result into temporal history for next frame's reprojection.
        encoder.copy_texture_to_texture(
            targets._raw_tex.as_image_copy(),
            targets._history_tex.as_image_copy(),
            wgpu::Extent3d {
                width: targets.half_size[0],
                height: targets.half_size[1],
                depth_or_array_layers: 1,
            },
        );

        // 2. Optional depth-aware bilateral smoothing pass.
        let composite_source = if config.bilateral_blur {
            let bilateral_bg = make_bg(&targets.raw_view);
            let bilateral_pipe = if is_hdr {
                self.bilateral_hdr.as_ref().unwrap_or(&self.bilateral_ldr)
            } else {
                &self.bilateral_ldr
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Volumetric fog bilateral smooth"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.smooth_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(bilateral_pipe);
            pass.set_bind_group(0, &bilateral_bg, &[]);
            pass.draw(0..3, 0..1);
            &targets.smooth_view
        } else {
            &targets.raw_view
        };

        // 3. Premultiplied transmittance composite into HDR scene target.
        let composite_bg = make_bg(composite_source);
        let composite_pipe = match scene_format {
            wgpu::TextureFormat::Rgba16Float => {
                self.composite_hdr.as_ref().unwrap_or(&self.composite_ldr)
            }
            wgpu::TextureFormat::Rgba8UnormSrgb => &self.composite_srgb,
            _ => &self.composite_ldr,
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Volumetric fog HDR scene composite"),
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
            pass.set_pipeline(composite_pipe);
            pass.set_bind_group(0, &composite_bg, &[]);
            pass.draw(0..3, 0..1);
        }

        self.has_history = true;
        self.prev_view_proj = frame.view_proj;
        self.frame_index = self.frame_index.wrapping_add(1);
        self.stats.last_used_raymarch = true;
        self.stats.last_used_analytical_fallback = false;
        self.stats.frames_rendered = self.stats.frames_rendered.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volumetric_fog_wgsl_validates_strict_naga_and_translates_to_webgl2() {
        let module = naga::front::wgsl::parse_str(VOLUMETRIC_FOG_WGSL).unwrap_or_else(|e| {
            panic!(
                "volumetric_fog.wgsl parse failed:\n{}",
                e.emit_to_string(VOLUMETRIC_FOG_WGSL)
            )
        });
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("volumetric_fog.wgsl must pass strict WebGPU validation");
        let names: Vec<&str> = module
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "vs_volumetric",
                "fs_volumetric_raymarch",
                "fs_volumetric_bilateral",
                "fs_volumetric_composite",
                "fs_analytical_height_fog",
            ]
        );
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
        assert!(include_str!("source_stamp.rs").contains("volumetric_fog.wgsl"));
    }

    #[cfg(feature = "native")]
    #[test]
    fn volumetric_fog_renders_god_ray_beam_brighter_than_shadow_blocker() {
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
                label: Some("Volumetric fog test device"),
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

        let size = [64u32, 64u32];
        let scene_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test scene"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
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

        // Populate soft_depth with far plane (~0.95 packed in 24-bit).
        let soft_depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test soft_depth"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut depth_rgba = vec![0u8; (size[0] * size[1] * 4) as usize];
        let packed = (0.95_f32 * 16_777_215.0) as u32;
        for px in depth_rgba.as_chunks_mut::<4>().0 {
            px[0] = ((packed >> 16) & 255) as u8;
            px[1] = ((packed >> 8) & 255) as u8;
            px[2] = (packed & 255) as u8;
            px[3] = 255;
        }
        queue.write_texture(
            soft_depth_tex.as_image_copy(),
            &depth_rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size[0] * 4),
                rows_per_image: Some(size[1]),
            },
            wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
        );
        let soft_depth_view = soft_depth_tex.create_view(&Default::default());

        // Build a 64x64 shadow map where left half is blocked (depth=0.02) and right half is lit (depth=1.0).
        // Populate via render pass since WebGPU forbids `write_texture` to Depth32Float.
        let shadow_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test shadow map"),
            size: wgpu::Extent3d {
                width: 64,
                height: 64,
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
        let blocker_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test shadow blocker shader"),
            source: wgpu::ShaderSource::Wgsl(
                r#"
                @vertex fn vs_blocker(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
                    let pts = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
                    return vec4<f32>(pts[i], 0.02, 1.0);
                }
                "#
                .into(),
            ),
        });
        let blocker_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("test blocker pl"),
            bind_group_layouts: &[],
            immediate_size: 0,
        });
        let blocker_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("test blocker pipe"),
            layout: Some(&blocker_pl),
            vertex: wgpu::VertexState {
                module: &blocker_shader,
                entry_point: Some("vs_blocker"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: None,
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        {
            let mut init_enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = init_enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("init shadow blocker left half"),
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
                pass.set_scissor_rect(0, 0, 32, 64);
                pass.set_pipeline(&blocker_pipe);
                pass.draw(0..3, 0..1);
            }
            queue.submit([init_enc.finish()]);
        }
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("test shadow cmp sampler"),
            compare: Some(wgpu::CompareFunction::LessEqual),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let mut fog = VolumetricFogRenderer::new(&device, false, true, None);
        let eye = Vec3::new(0.0, 2.0, 10.0);
        let view = Mat4::look_at_rh(eye, Vec3::new(0.0, 2.0, 0.0), Vec3::Y);
        let proj = Mat4::perspective_rh(60.0_f32.to_radians(), 1.0, 0.1, 100.0);
        let view_proj = proj * view;
        // Map world X in [-10, 10] directly across shadow map U in [0, 1] so X<0 is shadowed and X>0 is sunlit!
        let light_view_proj = Mat4::orthographic_rh(-10.0, 10.0, -10.0, 10.0, -20.0, 40.0);

        let config = VolumetricFogConfig {
            enabled: true,
            density: 0.12,
            scattering: 2.5,
            anisotropy: 0.65,
            height_falloff: 0.02,
            base_height: 0.0,
            max_distance: 40.0,
            steps: 32,
            color: [0.3, 0.35, 0.45],
            sun_tint: [1.0, 0.9, 0.7],
            temporal_blend: 0.0,
            bilateral_blur: true,
        };
        let frame = VolumetricFogFrameParams {
            view_proj,
            light_view_proj,
            eye,
            sun_direction: Vec3::new(0.0, 0.15, -1.0).normalize(),
            sun_color: Vec3::new(1.5, 1.35, 1.1),
            shadow_enabled: true,
            shadow_cascade_u_scale: 1.0,
        };

        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clear black"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &scene_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
        }
        fog.encode(
            &device,
            &queue,
            &mut encoder,
            &config,
            &frame,
            &scene_view,
            wgpu::TextureFormat::Rgba8Unorm,
            size,
            &soft_depth_view,
            &shadow_view,
            &shadow_sampler,
        );
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fog readback"),
            size: (size[0] * size[1] * 4) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            scene_tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size[0] * 4),
                    rows_per_image: Some(size[1]),
                },
            },
            wgpu::Extent3d {
                width: size[0],
                height: size[1],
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
        let data = slice.get_mapped_range().unwrap();
        let mut left_sum = 0u64;
        let mut right_sum = 0u64;
        for y in 16..48 {
            for x in 4..24 {
                let idx = (y * 64 + x) * 4;
                left_sum +=
                    u64::from(data[idx]) + u64::from(data[idx + 1]) + u64::from(data[idx + 2]);
            }
            for x in 40..60 {
                let idx = (y * 64 + x) * 4;
                right_sum +=
                    u64::from(data[idx]) + u64::from(data[idx + 1]) + u64::from(data[idx + 2]);
            }
        }
        assert!(fog.stats().last_used_raymarch);
        assert!(
            right_sum > left_sum + 2000,
            "Sunlit volumetric god-ray beam (right_sum={right_sum}) must be significantly brighter than shadowed blocker region (left_sum={left_sum})"
        );
        drop(data);
        readback.unmap();

        // Also verify the WebGL2 analytical height-fog fallback produces non-blank scattering.
        fog.set_force_analytical_fallback(true);
        let mut enc2 = device.create_command_encoder(&Default::default());
        {
            let _clear = enc2.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clear black 2"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &scene_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
        }
        fog.encode(
            &device,
            &queue,
            &mut enc2,
            &config,
            &frame,
            &scene_view,
            wgpu::TextureFormat::Rgba8Unorm,
            size,
            &soft_depth_view,
            &shadow_view,
            &shadow_sampler,
        );
        enc2.copy_texture_to_buffer(
            scene_tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size[0] * 4),
                    rows_per_image: Some(size[1]),
                },
            },
            wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc2.finish()]);
        let slice2 = readback.slice(..);
        let (tx2, rx2) = std::sync::mpsc::channel();
        slice2.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx2.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx2.recv().unwrap().unwrap();
        let data2 = slice2.get_mapped_range().unwrap();
        let total_luma: u64 = data2
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| u64::from(px[0]) + u64::from(px[1]) + u64::from(px[2]))
            .sum();
        assert!(fog.stats().last_used_analytical_fallback);
        assert!(
            total_luma > 50_000,
            "Analytical height-fog fallback must render visible scattering (total_luma={total_luma})"
        );
    }
}
