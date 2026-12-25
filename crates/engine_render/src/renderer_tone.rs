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
    encode_surface: bool,
    linear_filtering: bool,
    direct_output: RefCell<Option<wgpu::TextureView>>,
    direct_output_used: Cell<bool>,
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
}

impl Tone {
    pub fn new(
        device: &wgpu::Device,
        surface_format: wgpu::TextureFormat,
        hdr_supported: bool,
        linear_filtering: bool,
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
        let needs_surface_pipelines = surface_format != DISPLAY_FORMAT;
        Self {
            ssao,
            tone: make("tone_fragment", DISPLAY_FORMAT),
            tone_surface: needs_surface_pipelines.then(|| make("tone_fragment", surface_format)),
            fxaa: make("fxaa_fragment", DISPLAY_FORMAT),
            fxaa_surface: needs_surface_pipelines.then(|| make("fxaa_fragment", surface_format)),
            bloom_hdr: hdr_supported.then(|| bloom(wgpu::TextureFormat::Rgba16Float)),
            lut: lut::Pipeline::new(device, &layout, &shader, surface_format, pipeline_cache),
            layout,
            linear_sampler,
            encode_surface: !surface_format.is_srgb(),
            linear_filtering,
            direct_output: RefCell::new(None),
            direct_output_used: Cell::new(false),
        }
    }

    pub fn linear_filtering(&self) -> bool {
        self.linear_filtering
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

    pub fn bind(&self, device: &wgpu::Device, textures: Textures) -> Bindings {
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
        self.process_with_lighting_profiled(queue, encoder, bindings, params, sun_dir, vp, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn process_with_lighting_profiled(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        bindings: &Bindings,
        params: &ToneParams<'_>,
        sun_dir: [f32; 3],
        vp: Option<[[f32; 4]; 4]>,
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
        let mut count = 1;
        let ssao_active = post.ssao.enabled && post.ssao.intensity > 0.;
        let contact_active = post.contact_shadows.enabled && post.contact_shadows.intensity > 0.;
        if (ssao_active || contact_active) && params.ssao_camera.is_some() {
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
        if post.bloom.enabled && params.hdr {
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
