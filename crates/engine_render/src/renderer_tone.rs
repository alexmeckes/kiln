//! Bloom, exposure/tone mapping, fused LUT grading and FXAA. Each target owns one persistent
//! settings buffer and the bind groups for its textures, created with the
//! target; a frame only rewrites the buffer and records the passes.
//!
//! The two display textures of a target are `tone` and `antialiased`, and a frame's
//! result is always `tone` without FXAA and `antialiased` with it (`Target::output`).
//! LUT grading is fused directly into the tone pass (`tone_graded_fragment`), eliminating
//! a full-resolution color write/read pass whenever a LUT or preset is active. When a
//! single-view 1:1 non-pixel frame is eligible, the final post pass renders directly into
//! the swapchain/offscreen output target, eliminating the final compose blit pass.
use super::lut::{self, Grade};
use super::post::{
    DISPLAY_FORMAT, fullscreen_pass_groups_with_timestamps, fullscreen_pass_with_timestamps,
    fullscreen_pipeline, linear_sampler_layout, settings_buffer, texture_layout,
    texture_layout_filterable, uniform_layout,
};
use super::program_shader;
use crate::gpu_profiler::{GpuProfiler, PassCategory};
use bytemuck::{Pod, Zeroable};
use engine_model::{PostProcessSettings, ToneMapping};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(super) const UBER_POST_WGSL: &str = include_str!("uber_post.wgsl");
pub(super) const BLOOM_COMPUTE_WGSL: &str = include_str!("bloom_compute.wgsl");
pub(super) const TONE_FXAA_COMPUTE_WGSL: &str = include_str!("tone_fxaa_compute.wgsl");

/// Mirrors `UberPostParams` in `uber_post.wgsl` (96 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct UberPostParams {
    proj_scalars: [f32; 4],
    view_info: [f32; 4],
    ssao: [f32; 4],
    contact: [f32; 4],
    contact_sun_view: [f32; 4],
    dims: [u32; 4],
}
const UBER_POST_PARAMS_WORDS: usize = std::mem::size_of::<UberPostParams>() / 4;
const _: () = assert!(std::mem::size_of::<UberPostParams>() == 96);

/// Mirrors `BloomComputeParams` in `bloom_compute.wgsl` (16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct BloomComputeParams {
    bloom: [f32; 4],
}
const BLOOM_COMPUTE_PARAMS_WORDS: usize = std::mem::size_of::<BloomComputeParams>() / 4;
const _: () = assert!(std::mem::size_of::<BloomComputeParams>() == 16);

/// Cached view-space projection scalars for 1-pass LDS compute SSAO + Contact Shadows,
/// eliminating all per-pixel `mat4` unprojects/projects.
#[derive(Clone, Copy)]
pub(super) struct UberPostCamera {
    pub proj_scalars: [f32; 4],
    pub ndc_offset: [f32; 2],
    pub view_matrix: glam::Mat4,
    pub pixels_per_meter: f32,
    pub perspective: bool,
}

impl UberPostCamera {
    pub fn from_view(
        camera: &super::camera::Camera,
        size: [u32; 2],
        soft_depth_vp: glam::Mat4,
    ) -> Option<Self> {
        let view_matrix = camera.view_matrix();
        if view_matrix.determinant().abs() < 1e-12 {
            return None;
        }
        let proj = soft_depth_vp * view_matrix.inverse();
        let m00 = proj.x_axis.x;
        let m11 = proj.y_axis.y;
        let m22 = proj.z_axis.z;
        let m32 = proj.w_axis.z;
        if m00.abs() < 1e-8 || m11.abs() < 1e-8 || m22.abs() < 1e-8 {
            return None;
        }
        let is_persp = camera.perspective && proj.z_axis.w < -0.5;
        let (proj_scalars, ndc_offset) = if is_persp {
            (
                [1.0 / m00, 1.0 / m11, m22, m32],
                [-proj.z_axis.x, -proj.z_axis.y],
            )
        } else {
            (
                [1.0 / m00, 1.0 / m11, -1.0 / m22, m32 / m22],
                [proj.w_axis.x, proj.w_axis.y],
            )
        };
        if !proj_scalars.iter().all(|v| v.is_finite()) || !ndc_offset.iter().all(|v| v.is_finite())
        {
            return None;
        }
        let height = size[1].max(1) as f32;
        let pixels_per_meter = if camera.perspective {
            height / (2.0 * (camera.fov_y * 0.5).tan().max(1e-4))
        } else {
            height / camera.ortho_height.max(1e-4)
        };
        Some(Self {
            proj_scalars,
            ndc_offset,
            view_matrix,
            pixels_per_meter,
            perspective: is_persp,
        })
    }

    fn build_params(
        &self,
        post: &PostProcessSettings,
        sun_dir_world: [f32; 3],
        full_size: [u32; 2],
    ) -> UberPostParams {
        let ssao_active = post.ssao.enabled && post.ssao.intensity > 0.;
        let contact_active = post.contact_shadows.enabled && post.contact_shadows.intensity > 0.;
        let raw_sun = glam::Vec3::from_array(sun_dir_world);
        let world_sun = if raw_sun.is_finite() && raw_sun.length_squared() > 1e-8 {
            raw_sun.normalize()
        } else {
            glam::Vec3::from_array(DEFAULT_CONTACT_SUN_DIR).normalize()
        };
        let view_sun = self
            .view_matrix
            .transform_vector3(world_sun)
            .normalize_or_zero();
        UberPostParams {
            proj_scalars: self.proj_scalars,
            view_info: [
                self.ndc_offset[0],
                self.ndc_offset[1],
                self.pixels_per_meter,
                if self.perspective { 1.0 } else { 0.0 },
            ],
            ssao: if ssao_active {
                [post.ssao.radius, post.ssao.bias, post.ssao.intensity, 1.0]
            } else {
                [0.0; 4]
            },
            contact: if contact_active {
                [
                    post.contact_shadows.length,
                    post.contact_shadows.thickness,
                    post.contact_shadows.intensity,
                    1.0,
                ]
            } else {
                [0.0; 4]
            },
            contact_sun_view: [view_sun.x, view_sun.y, view_sun.z, 0.0],
            dims: [
                full_size[0].max(1),
                full_size[1].max(1),
                full_size[0].div_ceil(2).max(1),
                full_size[1].div_ceil(2).max(1),
            ],
        }
    }
}

/// Mirrors `ToneSettings` in `tone.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ToneSettings {
    tone: [f32; 4],
    tint: [f32; 4],
    bloom: [f32; 4],
    lut: [f32; 4],
    view: [f32; 4],
    feel: [f32; 4],
    ssao: [f32; 4],
    ssao_eye: [f32; 4],
    ssao_forward: [f32; 4],
    ssao_inv_vp: [[f32; 4]; 4],
    dof: [f32; 4],
    contact: [f32; 4],
    contact_sun: [f32; 4],
    ssao_vp: [[f32; 4]; 4],
}
const TONE_SETTINGS_WORDS: usize = std::mem::size_of::<ToneSettings>() / 4;
const DEFAULT_CONTACT_SUN_DIR: [f32; 3] = [0.4, 0.85, 0.35];

/// View reconstruction inputs supplied only when SSAO is active.
#[derive(Clone, Copy)]
pub(super) struct SsaoCamera {
    pub inverse_view_projection: [[f32; 4]; 4],
    pub eye: [f32; 3],
    pub forward: [f32; 3],
    pub pixels_per_meter: f32,
    pub perspective: bool,
}
impl SsaoCamera {
    pub fn from_view(
        camera: &super::camera::Camera,
        size: [u32; 2],
        projection: glam::Mat4,
    ) -> Self {
        let eye = camera.eye();
        let forward = (camera.target - eye).normalize();
        let height = size[1].max(1) as f32;
        let pixels_per_meter = if camera.perspective {
            height / (2.0 * (camera.fov_y * 0.5).tan().max(1e-4))
        } else {
            height / camera.ortho_height.max(1e-4)
        };
        Self {
            inverse_view_projection: projection.inverse().to_cols_array_2d(),
            eye: eye.to_array(),
            forward: forward.to_array(),
            pixels_per_meter,
            perspective: camera.perspective,
        }
    }
}

pub(super) struct ToneParams<'a> {
    pub post: &'a PostProcessSettings,
    pub exposure: f32,
    pub hdr: bool,
    pub time_seconds: f32,
    pub grade: Option<&'a Grade>,
    pub ssao_camera: Option<SsaoCamera>,
}
impl ToneSettings {
    #[cfg(test)]
    fn new(params: &ToneParams<'_>) -> Self {
        Self::new_with_lighting(params, DEFAULT_CONTACT_SUN_DIR, None)
    }

    fn new_with_lighting(
        params: &ToneParams<'_>,
        sun_dir: [f32; 3],
        vp: Option<[[f32; 4]; 4]>,
    ) -> Self {
        let post = params.post;
        let tone_mode = match post.tone_mapping {
            ToneMapping::Aces => 0.,
            ToneMapping::None => 1.,
            ToneMapping::Agx => 2.,
            ToneMapping::Reinhard => 3.,
        };
        let grain_time = if post.film_grain > 0. {
            params.time_seconds
        } else {
            0.
        };
        let dither_flag = if post.dither { 1. } else { 0. };
        let ssao_active = post.ssao.enabled && post.ssao.intensity > 0.;
        let dof_active = post.dof.enabled && post.dof.max_blur > 0.;
        let contact_active = post.contact_shadows.enabled && post.contact_shadows.intensity > 0.;
        let needs_camera = ssao_active || dof_active || contact_active;
        let (
            px_scale,
            persp_flag,
            ssao_vec,
            ssao_eye,
            ssao_forward,
            ssao_inv_vp,
            dof_vec,
            contact_vec,
            contact_sun,
            ssao_vp,
        ) = if needs_camera && let Some(cam) = params.ssao_camera {
            let ssao_v = if ssao_active {
                [post.ssao.radius, post.ssao.bias, post.ssao.intensity, 1.]
            } else {
                [0.; 4]
            };
            let dof_v = if dof_active {
                [
                    post.dof.focus_distance,
                    post.dof.focus_range,
                    post.dof.max_blur,
                    1.,
                ]
            } else {
                [0.; 4]
            };
            let (contact_v, sun_v, vp_mat) = if contact_active {
                let raw_sun = glam::Vec3::from_array(sun_dir);
                let norm_sun = if raw_sun.is_finite() && raw_sun.length_squared() > 1e-8 {
                    raw_sun.normalize()
                } else {
                    glam::Vec3::from_array(DEFAULT_CONTACT_SUN_DIR).normalize()
                };
                let resolved_vp = vp.unwrap_or_else(|| {
                    let inv_vp = glam::Mat4::from_cols_array_2d(&cam.inverse_view_projection);
                    if inv_vp.determinant().abs() > 1e-12 {
                        inv_vp.inverse().to_cols_array_2d()
                    } else {
                        [[0.; 4]; 4]
                    }
                });
                (
                    [
                        post.contact_shadows.length,
                        post.contact_shadows.thickness,
                        post.contact_shadows.intensity,
                        1.,
                    ],
                    [norm_sun.x, norm_sun.y, norm_sun.z, 0.],
                    resolved_vp,
                )
            } else {
                ([0.; 4], [0.; 4], [[0.; 4]; 4])
            };
            (
                cam.pixels_per_meter,
                if cam.perspective { 1. } else { 0. },
                ssao_v,
                [cam.eye[0], cam.eye[1], cam.eye[2], post.sharpen],
                [cam.forward[0], cam.forward[1], cam.forward[2], dither_flag],
                cam.inverse_view_projection,
                dof_v,
                contact_v,
                sun_v,
                vp_mat,
            )
        } else {
            (
                0.,
                0.,
                [0.; 4],
                [0., 0., 0., post.sharpen],
                [0., 0., 0., dither_flag],
                [[0.; 4]; 4],
                [0.; 4],
                [0.; 4],
                [0.; 4],
                [[0.; 4]; 4],
            )
        };
        Self {
            tone: [
                post.exposure * params.exposure,
                post.contrast,
                post.saturation,
                tone_mode,
            ],
            tint: [post.tint[0], post.tint[1], post.tint[2], post.bloom.knee],
            bloom: [
                post.bloom.threshold,
                post.bloom.strength,
                post.bloom.radius,
                if post.bloom.enabled && params.hdr {
                    1.
                } else {
                    0.
                },
            ],
            lut: params.grade.map_or([0.; 4], |grade| grade.settings),
            view: [
                params.grade.map_or(0, |grade| grade.overscan) as f32,
                grain_time,
                px_scale,
                persp_flag,
            ],
            feel: [
                post.vignette,
                post.chromatic_aberration,
                post.film_grain,
                post.crt_scanlines,
            ],
            ssao: ssao_vec,
            ssao_eye,
            ssao_forward,
            ssao_inv_vp,
            dof: dof_vec,
            contact: contact_vec,
            contact_sun,
            ssao_vp,
        }
    }
}

struct ComputeBloomPipelines {
    layout: wgpu::BindGroupLayout,
    extract_pipeline: wgpu::ComputePipeline,
    down_pipeline: wgpu::ComputePipeline,
    up_pipeline: wgpu::ComputePipeline,
}

struct ComputePostPipelines {
    uber_1x_layout: wgpu::BindGroupLayout,
    uber_1x_pipeline: wgpu::ComputePipeline,
    uber_4x: Option<(wgpu::BindGroupLayout, wgpu::ComputePipeline)>,
    bloom: Option<ComputeBloomPipelines>,
    tone_compute_layout: wgpu::BindGroupLayout,
    tone_only_pipeline: wgpu::ComputePipeline,
    tone_fxaa_pipeline: wgpu::ComputePipeline,
    tone_graded_pipeline: Option<wgpu::ComputePipeline>,
    tone_graded_fxaa_pipeline: Option<wgpu::ComputePipeline>,
}

impl ComputePostPipelines {
    fn new(
        device: &wgpu::Device,
        hdr_supported: bool,
        depth_4x_supported: bool,
        lut_layout_3d: Option<&wgpu::BindGroupLayout>,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let uber_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("1-pass LDS compute SSAO + contact shadows + bilateral blur"),
            source: wgpu::ShaderSource::Wgsl(UBER_POST_WGSL.into()),
        });
        let uber_uniform_entry = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(
                    std::mem::size_of::<UberPostParams>() as u64
                ),
            },
            count: None,
        };
        let uber_out_entry = wgpu::BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: wgpu::TextureFormat::Rgba8Unorm,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        };
        let uber_1x_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Uber post 1x depth layout"),
            entries: &[
                uber_uniform_entry,
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                uber_out_entry,
            ],
        });
        let uber_1x_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Uber post 1x pipeline layout"),
            bind_group_layouts: &[Some(&uber_1x_layout)],
            immediate_size: 0,
        });
        let uber_1x_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Uber post 1x compute pipeline"),
            layout: Some(&uber_1x_pl),
            module: &uber_shader,
            entry_point: Some("uber_ssao_contact_blur_1x"),
            compilation_options: Default::default(),
            cache: pipeline_cache,
        });
        let uber_4x = depth_4x_supported.then(|| {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Uber post 4x MSAA depth layout"),
                entries: &[
                    uber_uniform_entry,
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: true,
                        },
                        count: None,
                    },
                    uber_out_entry,
                ],
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Uber post 4x MSAA pipeline layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Uber post 4x MSAA compute pipeline"),
                layout: Some(&pl),
                module: &uber_shader,
                entry_point: Some("uber_ssao_contact_blur_4x"),
                compilation_options: Default::default(),
                cache: pipeline_cache,
            });
            (layout, pipe)
        });

        let bloom = hdr_supported.then(|| {
            let bloom_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Compute dual-filter bloom"),
                source: wgpu::ShaderSource::Wgsl(BLOOM_COMPUTE_WGSL.into()),
            });
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Compute dual-filter bloom layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<
                                BloomComputeParams,
                            >()
                                as u64),
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 4,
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
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Compute dual-filter bloom pipeline layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let make_bloom = |entry, label| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(label),
                    layout: Some(&pl),
                    module: &bloom_shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: pipeline_cache,
                })
            };
            ComputeBloomPipelines {
                layout,
                extract_pipeline: make_bloom("bloom_extract_down", "Compute bloom extract/down"),
                down_pipeline: make_bloom("bloom_dual_down", "Compute bloom dual downsample"),
                up_pipeline: make_bloom("bloom_dual_up", "Compute bloom dual upsample"),
            }
        });

        let tone_compute_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Fused Tone + Hardware 3D LUT + LDS FXAA compute"),
            source: wgpu::ShaderSource::Wgsl(TONE_FXAA_COMPUTE_WGSL.into()),
        });
        let tex_filt = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let tex_unfilt = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let tone_compute_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Fused tone+FXAA compute layout"),
                entries: &[
                    tex_filt(0),
                    tex_filt(1),
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(
                                std::mem::size_of::<ToneSettings>() as u64,
                            ),
                        },
                        count: None,
                    },
                    tex_unfilt(3),
                    tex_unfilt(4),
                    wgpu::BindGroupLayoutEntry {
                        binding: 5,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 6,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::StorageTexture {
                            access: wgpu::StorageTextureAccess::WriteOnly,
                            format: wgpu::TextureFormat::Rgba8Unorm,
                            view_dimension: wgpu::TextureViewDimension::D2,
                        },
                        count: None,
                    },
                ],
            });
        let ungraded_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Fused tone+FXAA compute pipeline layout"),
            bind_group_layouts: &[Some(&tone_compute_layout)],
            immediate_size: 0,
        });
        let tone_only_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Tone-only compute pipeline"),
            layout: Some(&ungraded_pl),
            module: &tone_compute_shader,
            entry_point: Some("tone_only_compute"),
            compilation_options: Default::default(),
            cache: pipeline_cache,
        });
        let tone_fxaa_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Fused Tone + LDS FXAA compute pipeline"),
            layout: Some(&ungraded_pl),
            module: &tone_compute_shader,
            entry_point: Some("tone_fxaa_compute"),
            compilation_options: Default::default(),
            cache: pipeline_cache,
        });
        let (tone_graded_pipeline, tone_graded_fxaa_pipeline) =
            if let Some(lut_layout) = lut_layout_3d {
                let graded_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Fused tone+3D LUT+FXAA compute pipeline layout"),
                    bind_group_layouts: &[Some(&tone_compute_layout), Some(lut_layout)],
                    immediate_size: 0,
                });
                (
                    Some(
                        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                            label: Some("Tone + 3D LUT compute pipeline"),
                            layout: Some(&graded_pl),
                            module: &tone_compute_shader,
                            entry_point: Some("tone_graded_compute"),
                            compilation_options: Default::default(),
                            cache: pipeline_cache,
                        }),
                    ),
                    Some(
                        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                            label: Some("Fused Tone + 3D LUT + LDS FXAA compute pipeline"),
                            layout: Some(&graded_pl),
                            module: &tone_compute_shader,
                            entry_point: Some("tone_graded_fxaa_compute"),
                            compilation_options: Default::default(),
                            cache: pipeline_cache,
                        }),
                    ),
                )
            } else {
                (None, None)
            };

        Self {
            uber_1x_layout,
            uber_1x_pipeline,
            uber_4x,
            bloom,
            tone_compute_layout,
            tone_only_pipeline,
            tone_fxaa_pipeline,
            tone_graded_pipeline,
            tone_graded_fxaa_pipeline,
        }
    }
}

pub(super) struct Tone {
    layout: wgpu::BindGroupLayout,
    linear_sampler: Option<wgpu::Sampler>,
    ssao: [wgpu::RenderPipeline; 3],
    tone: wgpu::RenderPipeline,
    tone_surface: Option<wgpu::RenderPipeline>,
    fxaa: wgpu::RenderPipeline,
    fxaa_surface: Option<wgpu::RenderPipeline>,
    bloom_hdr: Option<[wgpu::RenderPipeline; 3]>,
    pub lut: lut::Pipeline,
    compute_post: Option<ComputePostPipelines>,
    encode_surface: bool,
    linear_filtering: bool,
    direct_output: RefCell<Option<wgpu::TextureView>>,
    direct_output_used: Cell<bool>,
    last_uber_ssao_compute: Cell<bool>,
    last_bloom_compute: Cell<bool>,
    last_fused_tone_fxaa_compute: Cell<bool>,
}

/// The textures of one target that the tone passes read and write.
pub(super) struct Textures<'a> {
    pub scene: &'a wgpu::TextureView,
    pub bloom_a: &'a wgpu::TextureView,
    pub bloom_b: &'a wgpu::TextureView,
    pub ssao_a: &'a wgpu::TextureView,
    pub ssao_b: &'a wgpu::TextureView,
    pub depth: &'a wgpu::TextureView,
    pub tone: &'a wgpu::TextureView,
    pub antialiased: &'a wgpu::TextureView,
}

/// Additional native/WebGPU hardware depth + storage views bound for compute post passes.
pub(super) struct ComputeTargetInputs<'a> {
    pub size: [u32; 2],
    pub hdr: bool,
    pub depth_hw_1x: Option<&'a wgpu::TextureView>,
    pub depth_hw_4x: Option<&'a wgpu::TextureView>,
    pub tone_storage: Option<&'a wgpu::TextureView>,
    pub antialiased_storage: Option<&'a wgpu::TextureView>,
}

#[derive(Clone)]
struct BloomDispatchStep {
    group: wgpu::BindGroup,
    workgroups: [u32; 2],
}

#[derive(Clone)]
struct BloomComputeBindings {
    params: wgpu::Buffer,
    last_params: Rc<Cell<Option<[u32; BLOOM_COMPUTE_PARAMS_WORDS]>>>,
    _quarter: wgpu::Texture,
    _quarter_up: wgpu::Texture,
    _eighth: wgpu::Texture,
    extract: BloomDispatchStep,
    down_q: BloomDispatchStep,
    down_e: BloomDispatchStep,
    up_q: BloomDispatchStep,
    up_h: BloomDispatchStep,
}

#[derive(Clone)]
struct ComputeTargetBindings {
    size: [u32; 2],
    uber_params: wgpu::Buffer,
    uber_last_params: Rc<Cell<Option<[u32; UBER_POST_PARAMS_WORDS]>>>,
    uber_group: Option<wgpu::BindGroup>,
    uber_is_msaa: bool,
    bloom: Option<BloomComputeBindings>,
    tone_compute_group: Option<wgpu::BindGroup>,
    fxaa_compute_group: Option<wgpu::BindGroup>,
}

#[derive(Clone)]
struct Stage {
    group: wgpu::BindGroup,
    output: wgpu::TextureView,
}
/// Per-target pass state: rebuilt only when the target's textures are.
#[derive(Clone)]
pub(super) struct Bindings {
    settings: wgpu::Buffer,
    last_settings: Rc<Cell<Option<[u32; TONE_SETTINGS_WORDS]>>>,
    ssao: [Stage; 3],
    bloom: [Stage; 3],
    tone: Stage,
    fxaa: Stage,
    compute: Option<ComputeTargetBindings>,
}

impl Tone {
    #[cfg(test)]
    pub fn new(
        device: &wgpu::Device,
        surface_format: wgpu::TextureFormat,
        hdr_supported: bool,
        linear_filtering: bool,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        Self::new_with_compute(
            device,
            surface_format,
            hdr_supported,
            linear_filtering,
            false,
            false,
            pipeline_cache,
        )
    }

    pub fn new_with_compute(
        device: &wgpu::Device,
        surface_format: wgpu::TextureFormat,
        hdr_supported: bool,
        linear_filtering: bool,
        compute_post_supported: bool,
        depth_4x_supported: bool,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let (layout, linear_sampler, shader_source) = if linear_filtering {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Tone source/bloom/settings/depth/ssao/sampler"),
                entries: &[
                    texture_layout_filterable(0),
                    texture_layout_filterable(1),
                    uniform_layout(2, std::mem::size_of::<ToneSettings>()),
                    texture_layout(3),
                    texture_layout(4),
                    linear_sampler_layout(5),
                ],
            });
            let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("Post linear clamp sampler"),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Nearest,
                ..Default::default()
            });
            (
                layout,
                Some(sampler),
                std::borrow::Cow::Owned(program_shader::tone_filtered()),
            )
        } else {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Tone source/bloom/settings/depth/ssao"),
                entries: &[
                    texture_layout(0),
                    texture_layout(1),
                    uniform_layout(2, std::mem::size_of::<ToneSettings>()),
                    texture_layout(3),
                    texture_layout(4),
                ],
            });
            (
                layout,
                None,
                std::borrow::Cow::Borrowed(program_shader::TONE),
            )
        };
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Bloom, SSAO, tone mapping and FXAA"),
            source: wgpu::ShaderSource::Wgsl(shader_source),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Tone pipeline"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let make = |entry, format| {
            fullscreen_pipeline(
                device,
                &pipeline_layout,
                &shader,
                entry,
                format,
                false,
                pipeline_cache,
            )
        };
        let bloom = |format| {
            [
                make("bloom_extract", format),
                make("bloom_horizontal", format),
                make("bloom_vertical", format),
            ]
        };
        let ssao = [
            make("ssao_raw_fragment", wgpu::TextureFormat::Rgba8Unorm),
            make("ssao_blur_horizontal", wgpu::TextureFormat::Rgba8Unorm),
            make("ssao_blur_vertical", wgpu::TextureFormat::Rgba8Unorm),
        ];
        let use_3d_lut = compute_post_supported && linear_filtering;
        let lut = lut::Pipeline::new(
            device,
            &layout,
            &shader,
            surface_format,
            use_3d_lut,
            pipeline_cache,
        );
        let compute_post = (compute_post_supported && linear_filtering).then(|| {
            ComputePostPipelines::new(
                device,
                hdr_supported,
                depth_4x_supported,
                lut.uses_3d_lut().then(|| lut.bind_group_layout()),
                pipeline_cache,
            )
        });
        let needs_surface_pipelines = surface_format != DISPLAY_FORMAT;
        Self {
            ssao,
            tone: make("tone_fragment", DISPLAY_FORMAT),
            tone_surface: needs_surface_pipelines.then(|| make("tone_fragment", surface_format)),
            fxaa: make("fxaa_fragment", DISPLAY_FORMAT),
            fxaa_surface: needs_surface_pipelines.then(|| make("fxaa_fragment", surface_format)),
            bloom_hdr: hdr_supported.then(|| bloom(wgpu::TextureFormat::Rgba16Float)),
            lut,
            compute_post,
            layout,
            linear_sampler,
            encode_surface: !surface_format.is_srgb(),
            linear_filtering,
            direct_output: RefCell::new(None),
            direct_output_used: Cell::new(false),
            last_uber_ssao_compute: Cell::new(false),
            last_bloom_compute: Cell::new(false),
            last_fused_tone_fxaa_compute: Cell::new(false),
        }
    }

    pub fn linear_filtering(&self) -> bool {
        self.linear_filtering
    }

    #[inline]
    pub fn compute_post_supported(&self) -> bool {
        self.compute_post.is_some()
    }

    #[inline]
    pub fn uses_3d_lut(&self) -> bool {
        self.lut.uses_3d_lut()
    }

    #[inline]
    pub fn last_uber_ssao_compute(&self) -> bool {
        self.last_uber_ssao_compute.get()
    }

    #[inline]
    pub fn last_bloom_compute(&self) -> bool {
        self.last_bloom_compute.get()
    }

    #[inline]
    pub fn last_fused_tone_fxaa_compute(&self) -> bool {
        self.last_fused_tone_fxaa_compute.get()
    }

    /// Arm a direct swapchain/offscreen output target for the upcoming final post pass
    /// (single-view 1:1 non-pixel frames only). Consumed by `process_with_lighting_profiled`.
    pub fn set_direct_output(&self, output: Option<wgpu::TextureView>) {
        *self.direct_output.borrow_mut() = output;
        self.direct_output_used.set(false);
    }

    /// Clear any unconsumed direct output view and report whether direct output was used.
    pub fn take_direct_output_used(&self) -> bool {
        *self.direct_output.borrow_mut() = None;
        self.direct_output_used.replace(false)
    }

    #[cfg(test)]
    pub fn bind(&self, device: &wgpu::Device, textures: Textures) -> Bindings {
        self.bind_with_compute(device, textures, None)
    }

    pub fn bind_with_compute(
        &self,
        device: &wgpu::Device,
        textures: Textures,
        compute_inputs: Option<ComputeTargetInputs<'_>>,
    ) -> Bindings {
        let settings = settings_buffer(
            device,
            std::mem::size_of::<ToneSettings>(),
            "Persistent tone settings",
        );
        let stage = |source: &wgpu::TextureView,
                     bloom: &wgpu::TextureView,
                     ssao: &wgpu::TextureView,
                     output: &wgpu::TextureView| {
            let group = if let Some(sampler) = &self.linear_sampler {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Tone source binding (linear)"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(source),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(bloom),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: settings.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(textures.depth),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(ssao),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: wgpu::BindingResource::Sampler(sampler),
                        },
                    ],
                })
            } else {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Tone source binding"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(source),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(bloom),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: settings.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(textures.depth),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(ssao),
                        },
                    ],
                })
            };
            Stage {
                group,
                output: output.clone(),
            }
        };
        let compute = if let (Some(cp), Some(sampler), Some(inputs)) = (
            self.compute_post.as_ref(),
            self.linear_sampler.as_ref(),
            compute_inputs,
        ) {
            let uber_params = settings_buffer(
                device,
                std::mem::size_of::<UberPostParams>(),
                "Uber post SSAO+contact params",
            );
            let ssao_storage_ok = textures
                .ssao_a
                .texture()
                .usage()
                .contains(wgpu::TextureUsages::STORAGE_BINDING);
            let (uber_group, uber_is_msaa) = if ssao_storage_ok {
                if let (Some(depth_4x), Some((layout_4x, _))) =
                    (inputs.depth_hw_4x, cp.uber_4x.as_ref())
                {
                    (
                        Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("Uber post 4x MSAA bind group"),
                            layout: layout_4x,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: uber_params.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: wgpu::BindingResource::TextureView(depth_4x),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 3,
                                    resource: wgpu::BindingResource::TextureView(textures.ssao_a),
                                },
                            ],
                        })),
                        true,
                    )
                } else if let Some(depth_1x) = inputs.depth_hw_1x {
                    (
                        Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("Uber post 1x bind group"),
                            layout: &cp.uber_1x_layout,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: uber_params.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: wgpu::BindingResource::TextureView(depth_1x),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 3,
                                    resource: wgpu::BindingResource::TextureView(textures.ssao_a),
                                },
                            ],
                        })),
                        false,
                    )
                } else {
                    (None, false)
                }
            } else {
                (None, false)
            };

            let bloom_storage_ok = inputs.hdr
                && textures
                    .bloom_a
                    .texture()
                    .usage()
                    .contains(wgpu::TextureUsages::STORAGE_BINDING)
                && textures
                    .bloom_b
                    .texture()
                    .usage()
                    .contains(wgpu::TextureUsages::STORAGE_BINDING);
            let bloom = if bloom_storage_ok && let Some(bp) = cp.bloom.as_ref() {
                let half = [
                    inputs.size[0].div_ceil(2).max(1),
                    inputs.size[1].div_ceil(2).max(1),
                ];
                let quarter = [half[0].div_ceil(2).max(1), half[1].div_ceil(2).max(1)];
                let eighth = [quarter[0].div_ceil(2).max(1), quarter[1].div_ceil(2).max(1)];
                let make_hdr_storage = |dim: [u32; 2], label| {
                    device.create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width: dim[0],
                            height: dim[1],
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba16Float,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING
                            | wgpu::TextureUsages::STORAGE_BINDING,
                        view_formats: &[],
                    })
                };
                let quarter_tex = make_hdr_storage(quarter, "Compute bloom quarter-res");
                let quarter_up_tex = make_hdr_storage(quarter, "Compute bloom quarter-res up");
                let eighth_tex = make_hdr_storage(eighth, "Compute bloom eighth-res");
                let quarter_view = quarter_tex.create_view(&Default::default());
                let quarter_up_view = quarter_up_tex.create_view(&Default::default());
                let eighth_view = eighth_tex.create_view(&Default::default());
                let bloom_params = settings_buffer(
                    device,
                    std::mem::size_of::<BloomComputeParams>(),
                    "Compute dual-filter bloom params",
                );
                let make_step = |src: &wgpu::TextureView,
                                 base: &wgpu::TextureView,
                                 dst: &wgpu::TextureView,
                                 dst_dim: [u32; 2],
                                 label| {
                    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some(label),
                        layout: &bp.layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: bloom_params.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(src),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::TextureView(base),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::Sampler(sampler),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: wgpu::BindingResource::TextureView(dst),
                            },
                        ],
                    });
                    BloomDispatchStep {
                        group,
                        workgroups: [dst_dim[0].div_ceil(8), dst_dim[1].div_ceil(8)],
                    }
                };
                Some(BloomComputeBindings {
                    extract: make_step(
                        textures.scene,
                        textures.scene,
                        textures.bloom_b,
                        half,
                        "Compute bloom extract -> half",
                    ),
                    down_q: make_step(
                        textures.bloom_b,
                        textures.bloom_b,
                        &quarter_view,
                        quarter,
                        "Compute bloom half -> quarter",
                    ),
                    down_e: make_step(
                        &quarter_view,
                        &quarter_view,
                        &eighth_view,
                        eighth,
                        "Compute bloom quarter -> eighth",
                    ),
                    up_q: make_step(
                        &eighth_view,
                        &quarter_view,
                        &quarter_up_view,
                        quarter,
                        "Compute bloom eighth -> quarter up",
                    ),
                    up_h: make_step(
                        &quarter_up_view,
                        textures.bloom_b,
                        textures.bloom_a,
                        half,
                        "Compute bloom quarter up -> bloom_a",
                    ),
                    params: bloom_params,
                    last_params: Rc::new(Cell::new(None)),
                    _quarter: quarter_tex,
                    _quarter_up: quarter_up_tex,
                    _eighth: eighth_tex,
                })
            } else {
                None
            };

            let make_tone_compute_bg = |out_storage: &wgpu::TextureView, label| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(label),
                    layout: &cp.tone_compute_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(textures.scene),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(textures.bloom_a),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: settings.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(textures.depth),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::TextureView(textures.ssao_a),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: wgpu::BindingResource::Sampler(sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 6,
                            resource: wgpu::BindingResource::TextureView(out_storage),
                        },
                    ],
                })
            };
            let tone_compute_group = inputs
                .tone_storage
                .map(|v| make_tone_compute_bg(v, "Tone compute -> tone_storage"));
            let fxaa_compute_group = inputs
                .antialiased_storage
                .map(|v| make_tone_compute_bg(v, "Fused Tone+FXAA compute -> antialiased_storage"));

            Some(ComputeTargetBindings {
                size: inputs.size,
                uber_params,
                uber_last_params: Rc::new(Cell::new(None)),
                uber_group,
                uber_is_msaa,
                bloom,
                tone_compute_group,
                fxaa_compute_group,
            })
        } else {
            None
        };
        Bindings {
            ssao: [
                stage(
                    textures.scene,
                    textures.scene,
                    textures.ssao_b,
                    textures.ssao_a,
                ),
                stage(
                    textures.ssao_a,
                    textures.scene,
                    textures.ssao_a,
                    textures.ssao_b,
                ),
                stage(
                    textures.ssao_b,
                    textures.scene,
                    textures.ssao_b,
                    textures.ssao_a,
                ),
            ],
            bloom: [
                stage(
                    textures.scene,
                    textures.scene,
                    textures.ssao_a,
                    textures.bloom_a,
                ),
                stage(
                    textures.bloom_a,
                    textures.bloom_a,
                    textures.ssao_a,
                    textures.bloom_b,
                ),
                stage(
                    textures.bloom_b,
                    textures.bloom_b,
                    textures.ssao_a,
                    textures.bloom_a,
                ),
            ],
            tone: stage(
                textures.scene,
                textures.bloom_a,
                textures.ssao_a,
                textures.tone,
            ),
            fxaa: stage(
                textures.tone,
                textures.tone,
                textures.ssao_a,
                textures.antialiased,
            ),
            settings,
            last_settings: Rc::new(Cell::new(None)),
            compute,
        }
    }

    /// Record SSAO/contact shadows, bloom, DoF, fused tone mapping + LUT grade, game-feel
    /// post FX and FXAA for one target with an explicit world-space sun direction (pointing
    /// toward the sun) and optional view-projection matrix; returns the pass count.
    #[allow(dead_code)]
    pub(super) fn process_with_lighting(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        bindings: &Bindings,
        params: &ToneParams<'_>,
        sun_dir: [f32; 3],
        vp: Option<[[f32; 4]; 4]>,
    ) -> usize {
        self.process_with_lighting_and_uber_profiled(
            queue, encoder, bindings, params, sun_dir, vp, None, None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn process_with_lighting_and_uber_profiled(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        bindings: &Bindings,
        params: &ToneParams<'_>,
        sun_dir: [f32; 3],
        vp: Option<[[f32; 4]; 4]>,
        uber_camera: Option<UberPostCamera>,
        mut profiler: Option<&mut GpuProfiler>,
    ) -> usize {
        let post = params.post;
        let direct_view = self.direct_output.borrow_mut().take();
        let direct_active = direct_view.is_some();
        let mut settings_value = ToneSettings::new_with_lighting(params, sun_dir, vp);
        if direct_active && self.encode_surface {
            settings_value.contact_sun[3] = if post.fxaa { 2.0 } else { 1.0 };
        }
        let settings_bits: [u32; TONE_SETTINGS_WORDS] = bytemuck::cast(settings_value);
        if bindings.last_settings.get() != Some(settings_bits) {
            bindings.last_settings.set(Some(settings_bits));
            queue.write_buffer(&bindings.settings, 0, bytemuck::bytes_of(&settings_value));
        }
        if let Some(grade) = params.grade {
            self.lut.ensure_unpacked(encoder, grade);
        }

        self.last_uber_ssao_compute.set(false);
        self.last_bloom_compute.set(false);
        self.last_fused_tone_fxaa_compute.set(false);

        let mut count = 1;
        let ssao_active = post.ssao.enabled && post.ssao.intensity > 0.;
        let contact_active = post.contact_shadows.enabled && post.contact_shadows.intensity > 0.;
        if (ssao_active || contact_active) && params.ssao_camera.is_some() {
            if let (Some(cp), Some(cb), Some(ucam)) = (
                self.compute_post.as_ref(),
                bindings.compute.as_ref(),
                uber_camera.as_ref(),
            ) && let Some(uber_group) = cb.uber_group.as_ref()
            {
                let uber_params = ucam.build_params(post, sun_dir, cb.size);
                let uber_bits: [u32; UBER_POST_PARAMS_WORDS] = bytemuck::cast(uber_params);
                if cb.uber_last_params.get() != Some(uber_bits) {
                    cb.uber_last_params.set(Some(uber_bits));
                    queue.write_buffer(&cb.uber_params, 0, bytemuck::bytes_of(&uber_params));
                }
                let pipeline = if cb.uber_is_msaa {
                    &cp.uber_4x.as_ref().expect("uber 4x pipeline").1
                } else {
                    &cp.uber_1x_pipeline
                };
                let half_w = cb.size[0].div_ceil(2).max(1);
                let half_h = cb.size[1].div_ceil(2).max(1);
                {
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("1-pass LDS compute SSAO + contact shadows + bilateral blur"),
                        timestamp_writes: None,
                    });
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, uber_group, &[]);
                    pass.dispatch_workgroups(half_w.div_ceil(12), half_h.div_ceil(12), 1);
                }
                self.last_uber_ssao_compute.set(true);
                count += 1;
            } else {
                let label = match (ssao_active, contact_active) {
                    (true, true) => "Half-res SSAO + contact shadows pass",
                    (false, true) => "Half-res contact shadows pass",
                    (true, false) => "SSAO pass",
                    (false, false) => unreachable!(),
                };
                for (pipeline, stage) in self.ssao.iter().zip(&bindings.ssao) {
                    let ts = profiler
                        .as_deref_mut()
                        .and_then(|p| p.begin_pass(PassCategory::Post));
                    fullscreen_pass_with_timestamps(
                        encoder,
                        pipeline,
                        &stage.group,
                        &stage.output,
                        label,
                        ts,
                    );
                }
                count += 3;
            }
        }
        if post.bloom.enabled && params.hdr {
            if let (Some(cp), Some(cb)) = (self.compute_post.as_ref(), bindings.compute.as_ref())
                && let (Some(bp), Some(bb)) = (cp.bloom.as_ref(), cb.bloom.as_ref())
            {
                let bloom_params = BloomComputeParams {
                    bloom: [
                        post.bloom.threshold,
                        post.bloom.knee,
                        post.bloom.radius,
                        0.5,
                    ],
                };
                let bloom_bits: [u32; BLOOM_COMPUTE_PARAMS_WORDS] = bytemuck::cast(bloom_params);
                if bb.last_params.get() != Some(bloom_bits) {
                    bb.last_params.set(Some(bloom_bits));
                    queue.write_buffer(&bb.params, 0, bytemuck::bytes_of(&bloom_params));
                }
                {
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("Compute dual-filter bloom pyramid"),
                        timestamp_writes: None,
                    });
                    pass.set_pipeline(&bp.extract_pipeline);
                    pass.set_bind_group(0, &bb.extract.group, &[]);
                    pass.dispatch_workgroups(bb.extract.workgroups[0], bb.extract.workgroups[1], 1);

                    pass.set_pipeline(&bp.down_pipeline);
                    pass.set_bind_group(0, &bb.down_q.group, &[]);
                    pass.dispatch_workgroups(bb.down_q.workgroups[0], bb.down_q.workgroups[1], 1);
                    pass.set_bind_group(0, &bb.down_e.group, &[]);
                    pass.dispatch_workgroups(bb.down_e.workgroups[0], bb.down_e.workgroups[1], 1);

                    pass.set_pipeline(&bp.up_pipeline);
                    pass.set_bind_group(0, &bb.up_q.group, &[]);
                    pass.dispatch_workgroups(bb.up_q.workgroups[0], bb.up_q.workgroups[1], 1);
                    pass.set_bind_group(0, &bb.up_h.group, &[]);
                    pass.dispatch_workgroups(bb.up_h.workgroups[0], bb.up_h.workgroups[1], 1);
                }
                self.last_bloom_compute.set(true);
                count += 1;
            } else {
                let pipelines = self
                    .bloom_hdr
                    .as_ref()
                    .expect("HDR targets require admitted HDR pipelines");
                for (pipeline, stage) in pipelines.iter().zip(&bindings.bloom) {
                    let ts = profiler
                        .as_deref_mut()
                        .and_then(|p| p.begin_pass(PassCategory::Post));
                    fullscreen_pass_with_timestamps(
                        encoder,
                        pipeline,
                        &stage.group,
                        &stage.output,
                        "Bloom pass",
                        ts,
                    );
                }
                count += 3;
            }
        }

        // Native/WebGPU fused compute pass for intermediate targets (direct swapchain keeps fragment path).
        if !direct_active
            && let (Some(cp), Some(cb)) = (self.compute_post.as_ref(), bindings.compute.as_ref())
        {
            if post.fxaa
                && let Some(fxaa_group) = cb.fxaa_compute_group.as_ref()
            {
                let (pipeline, lut_group) =
                    match (params.grade, cp.tone_graded_fxaa_pipeline.as_ref()) {
                        (Some(grade), Some(pipe)) => (pipe, Some(&grade.group)),
                        (None, _) => (&cp.tone_fxaa_pipeline, None),
                        (Some(_), None) => {
                            unreachable!("compute_post with 3D LUT compiles graded pipeline")
                        }
                    };
                {
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("Fused Tone + 3D LUT + LDS FXAA compute"),
                        timestamp_writes: None,
                    });
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, fxaa_group, &[]);
                    if let Some(lg) = lut_group {
                        pass.set_bind_group(1, lg, &[]);
                    }
                    pass.dispatch_workgroups(cb.size[0].div_ceil(8), cb.size[1].div_ceil(8), 1);
                }
                self.last_fused_tone_fxaa_compute.set(true);
                return count;
            }
            if !post.fxaa
                && let Some(tone_group) = cb.tone_compute_group.as_ref()
            {
                let (pipeline, lut_group) = match (params.grade, cp.tone_graded_pipeline.as_ref()) {
                    (Some(grade), Some(pipe)) => (pipe, Some(&grade.group)),
                    (None, _) => (&cp.tone_only_pipeline, None),
                    (Some(_), None) => {
                        unreachable!("compute_post with 3D LUT compiles graded pipeline")
                    }
                };
                {
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("Tone + 3D LUT compute"),
                        timestamp_writes: None,
                    });
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, tone_group, &[]);
                    if let Some(lg) = lut_group {
                        pass.set_bind_group(1, lg, &[]);
                    }
                    pass.dispatch_workgroups(cb.size[0].div_ceil(16), cb.size[1].div_ceil(16), 1);
                }
                return count;
            }
        }

        let tone_direct = !post.fxaa && direct_active;
        let tone_output = if tone_direct {
            direct_view.as_ref().unwrap()
        } else {
            &bindings.tone.output
        };
        let ts = profiler
            .as_deref_mut()
            .and_then(|p| p.begin_pass(PassCategory::Post));
        if let Some(grade) = params.grade {
            let pipeline = if tone_direct {
                self.lut.pipeline_for_direct()
            } else {
                &self.lut.pipeline
            };
            fullscreen_pass_groups_with_timestamps(
                encoder,
                pipeline,
                &[&bindings.tone.group, &grade.group],
                tone_output,
                "Final exposure, tone mapping and LUT grade",
                ts,
            );
        } else {
            let pipeline = if tone_direct {
                self.tone_surface.as_ref().unwrap_or(&self.tone)
            } else {
                &self.tone
            };
            fullscreen_pass_with_timestamps(
                encoder,
                pipeline,
                &bindings.tone.group,
                tone_output,
                "Final exposure and tone mapping",
                ts,
            );
        }
        if post.fxaa {
            let stage = &bindings.fxaa;
            let fxaa_output = direct_view.as_ref().unwrap_or(&stage.output);
            let pipeline = if direct_active {
                self.fxaa_surface.as_ref().unwrap_or(&self.fxaa)
            } else {
                &self.fxaa
            };
            let ts = profiler.and_then(|p| p.begin_pass(PassCategory::Post));
            fullscreen_pass_with_timestamps(
                encoder,
                pipeline,
                &stage.group,
                fxaa_output,
                "FXAA",
                ts,
            );
            count += 1;
        }
        if direct_active {
            self.direct_output_used.set(true);
        }
        count
    }
}

#[cfg(test)]
#[path = "renderer_tone_tests.rs"]
mod tests;
