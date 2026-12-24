//! Bloom, exposure/tone mapping, LUT grading and FXAA. Each target owns one persistent
//! settings buffer and the bind groups for its textures, created with the
//! target; a frame only rewrites the buffer and records the passes.
//!
//! The two display textures of a target are `tone` and `antialiased`, and a frame's
//! result is always `tone` without FXAA and `antialiased` with it (`Target::output`).
//! With a grade the passes alternate between them: tone mapping writes `antialiased`,
//! the LUT pass reads it and writes `tone`, and FXAA then reads `tone`, as before.
use super::lut::{self, Grade};
use super::post::{
    DISPLAY_FORMAT, fullscreen_pass, fullscreen_pass_groups, fullscreen_pipeline, settings_buffer,
    texture_layout, uniform_layout,
};
use super::program_shader;
use bytemuck::{Pod, Zeroable};
use engine_model::{PostProcessSettings, ToneMapping};
use std::{cell::Cell, rc::Rc};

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
    ssao: [wgpu::RenderPipeline; 3],
    tone: wgpu::RenderPipeline,
    fxaa: wgpu::RenderPipeline,
    bloom_hdr: Option<[wgpu::RenderPipeline; 3]>,
    pub lut: lut::Pipeline,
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
    /// Tone mapping into `antialiased`, for a frame with a grade.
    graded_tone: Stage,
    /// The LUT pass: `antialiased` into `tone`.
    lut: Stage,
    fxaa: Stage,
}

impl Tone {
    pub fn new(device: &wgpu::Device, hdr_supported: bool) -> Self {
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
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Bloom, SSAO, tone mapping and FXAA"),
            source: wgpu::ShaderSource::Wgsl(program_shader::TONE.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Tone pipeline"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let make = |entry, format| {
            fullscreen_pipeline(device, &pipeline_layout, &shader, entry, format, false)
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
        Self {
            ssao,
            tone: make("tone_fragment", DISPLAY_FORMAT),
            fxaa: make("fxaa_fragment", DISPLAY_FORMAT),
            bloom_hdr: hdr_supported.then(|| bloom(wgpu::TextureFormat::Rgba16Float)),
            lut: lut::Pipeline::new(device, &layout, &shader),
            layout,
        }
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
                     output: &wgpu::TextureView| Stage {
            group: device.create_bind_group(&wgpu::BindGroupDescriptor {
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
            }),
            output: output.clone(),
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
            graded_tone: stage(
                textures.scene,
                textures.bloom_a,
                textures.ssao_a,
                textures.antialiased,
            ),
            lut: stage(
                textures.antialiased,
                textures.antialiased,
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

    /// Record SSAO/contact shadows, bloom, DoF, tone mapping, game-feel post FX, the optional LUT
    /// grade and FXAA for one target; returns the pass count.
    pub fn process(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        bindings: &Bindings,
        params: &ToneParams<'_>,
    ) -> usize {
        self.process_with_lighting(
            queue,
            encoder,
            bindings,
            params,
            DEFAULT_CONTACT_SUN_DIR,
            None,
        )
    }

    /// Record post-processing with an explicit world-space sun direction (pointing toward the sun)
    /// and optional view-projection matrix for depth-raymarched screen-space contact shadows.
    pub(super) fn process_with_lighting(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        bindings: &Bindings,
        params: &ToneParams<'_>,
        sun_dir: [f32; 3],
        vp: Option<[[f32; 4]; 4]>,
    ) -> usize {
        let post = params.post;
        let settings_value = ToneSettings::new_with_lighting(params, sun_dir, vp);
        let settings_bits: [u32; TONE_SETTINGS_WORDS] = bytemuck::cast(settings_value);
        if bindings.last_settings.get() != Some(settings_bits) {
            bindings.last_settings.set(Some(settings_bits));
            queue.write_buffer(&bindings.settings, 0, bytemuck::bytes_of(&settings_value));
        }
        let mut count = 1;
        let ssao_active = post.ssao.enabled && post.ssao.intensity > 0.;
        let contact_active = post.contact_shadows.enabled && post.contact_shadows.intensity > 0.;
        if (ssao_active || contact_active) && params.ssao_camera.is_some() {
            for (pipeline, stage) in self.ssao.iter().zip(&bindings.ssao) {
                fullscreen_pass(encoder, pipeline, &stage.group, &stage.output, "SSAO pass");
            }
            count += 3;
        }
        if post.bloom.enabled && params.hdr {
            let pipelines = self
                .bloom_hdr
                .as_ref()
                .expect("HDR targets require admitted HDR pipelines");
            for (pipeline, stage) in pipelines.iter().zip(&bindings.bloom) {
                fullscreen_pass(encoder, pipeline, &stage.group, &stage.output, "Bloom pass");
            }
            count += 3;
        }
        let stage = if params.grade.is_some() {
            &bindings.graded_tone
        } else {
            &bindings.tone
        };
        fullscreen_pass(
            encoder,
            &self.tone,
            &stage.group,
            &stage.output,
            "Final exposure and tone mapping",
        );
        if let Some(grade) = params.grade {
            let stage = &bindings.lut;
            fullscreen_pass_groups(
                encoder,
                &self.lut.pipeline,
                &[&stage.group, &grade.group],
                &stage.output,
                "LUT grade",
            );
            count += 1;
        }
        if post.fxaa {
            let stage = &bindings.fxaa;
            fullscreen_pass(encoder, &self.fxaa, &stage.group, &stage.output, "FXAA");
            count += 1;
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_mapping_selection_changes_only_reserved_uniform_lane() {
        let default = PostProcessSettings::default();
        let aces = ToneSettings::new(&ToneParams {
            post: &default,
            exposure: 1.,
            hdr: true,
            time_seconds: 0.,
            grade: None,
            ssao_camera: None,
        });
        assert_eq!(aces.tone, [1., 1., 1., 0.]);
        assert_eq!(aces.feel, [0., 0., 0., 0.]);
        assert_eq!(aces.ssao, [0., 0., 0., 0.]);
        let none_post = PostProcessSettings {
            tone_mapping: engine_model::ToneMapping::None,
            ..default.clone()
        };
        let none = ToneSettings::new(&ToneParams {
            post: &none_post,
            exposure: 1.,
            hdr: true,
            time_seconds: 0.,
            grade: None,
            ssao_camera: None,
        });
        assert_eq!(&none.tone[..3], &aces.tone[..3]);
        assert_eq!(none.tone[3], 1.);
        assert_eq!(none.tint, aces.tint);
        assert_eq!(none.bloom, aces.bloom);
        assert_eq!(none.feel, aces.feel);
        assert_eq!(none.ssao, aces.ssao);
        // Presentation time and camera state only enter the uniform when film_grain / SSAO are
        // active so static non-grain/non-SSAO frames continue skipping redundant uniform uploads.
        let idle = ToneSettings::new(&ToneParams {
            post: &default,
            exposure: 1.,
            hdr: true,
            time_seconds: 12.5,
            grade: None,
            ssao_camera: Some(SsaoCamera {
                inverse_view_projection: glam::Mat4::IDENTITY.to_cols_array_2d(),
                eye: [1., 2., 3.],
                forward: [0., 0., -1.],
                pixels_per_meter: 120.,
                perspective: true,
            }),
        });
        assert_eq!(idle.view[1], 0.);
        assert_eq!(idle.view[2], 0.);
        assert_eq!(idle.ssao, [0.; 4]);
        let feel_post = PostProcessSettings {
            vignette: 0.5,
            chromatic_aberration: 0.3,
            film_grain: 0.4,
            crt_scanlines: 0.7,
            ssao: engine_model::SsaoSettings {
                enabled: true,
                radius: 0.9,
                bias: 0.03,
                intensity: 1.3,
            },
            ..default
        };
        let feel = ToneSettings::new(&ToneParams {
            post: &feel_post,
            exposure: 1.,
            hdr: true,
            time_seconds: 12.5,
            grade: None,
            ssao_camera: Some(SsaoCamera {
                inverse_view_projection: glam::Mat4::IDENTITY.to_cols_array_2d(),
                eye: [1., 2., 3.],
                forward: [0., 0., -1.],
                pixels_per_meter: 120.,
                perspective: true,
            }),
        });
        assert_eq!(feel.feel, [0.5, 0.3, 0.4, 0.7]);
        assert_eq!(feel.view[1], 12.5);
        assert_eq!(feel.view[2], 120.);
        assert_eq!(feel.view[3], 1.);
        assert_eq!(feel.ssao, [0.9, 0.03, 1.3, 1.]);
    }

    #[test]
    fn wave32_post_sharpen_packs_into_ssao_eye_w_with_and_without_ssao() {
        let mut post = PostProcessSettings {
            sharpen: 0.75,
            ..Default::default()
        };
        let without_ssao = ToneSettings::new(&ToneParams {
            post: &post,
            exposure: 1.,
            hdr: true,
            time_seconds: 0.,
            grade: None,
            ssao_camera: None,
        });
        assert_eq!(without_ssao.ssao, [0.; 4]);
        assert_eq!(without_ssao.ssao_eye, [0., 0., 0., 0.75]);

        post.ssao.enabled = true;
        post.ssao.intensity = 1.0;
        let with_ssao = ToneSettings::new(&ToneParams {
            post: &post,
            exposure: 1.,
            hdr: true,
            time_seconds: 0.,
            grade: None,
            ssao_camera: Some(SsaoCamera {
                inverse_view_projection: glam::Mat4::IDENTITY.to_cols_array_2d(),
                eye: [4., 5., 6.],
                forward: [0., 0., -1.],
                pixels_per_meter: 100.,
                perspective: true,
            }),
        });
        assert_eq!(with_ssao.ssao_eye, [4., 5., 6., 0.75]);
    }

    #[test]
    fn wave33_post_dither_packs_into_ssao_forward_w_with_and_without_ssao() {
        let mut post = PostProcessSettings {
            dither: true,
            ..Default::default()
        };
        let without_ssao = ToneSettings::new(&ToneParams {
            post: &post,
            exposure: 1.,
            hdr: true,
            time_seconds: 0.,
            grade: None,
            ssao_camera: None,
        });
        assert_eq!(without_ssao.ssao, [0.; 4]);
        assert_eq!(without_ssao.ssao_forward, [0., 0., 0., 1.]);

        post.ssao.enabled = true;
        post.ssao.intensity = 1.0;
        let with_ssao = ToneSettings::new(&ToneParams {
            post: &post,
            exposure: 1.,
            hdr: true,
            time_seconds: 0.,
            grade: None,
            ssao_camera: Some(SsaoCamera {
                inverse_view_projection: glam::Mat4::IDENTITY.to_cols_array_2d(),
                eye: [4., 5., 6.],
                forward: [0., 0., -1.],
                pixels_per_meter: 100.,
                perspective: true,
            }),
        });
        assert_eq!(with_ssao.ssao_forward, [0., 0., -1., 1.]);

        let disabled = ToneSettings::new(&ToneParams {
            post: &PostProcessSettings::default(),
            exposure: 1.,
            hdr: true,
            time_seconds: 0.,
            grade: None,
            ssao_camera: None,
        });
        assert_eq!(disabled.ssao_forward, [0.; 4]);
    }

    #[test]
    fn wave34_bloom_knee_packs_into_tint_w() {
        let mut post = PostProcessSettings::default();
        let default_settings = ToneSettings::new(&ToneParams {
            post: &post,
            exposure: 1.,
            hdr: true,
            time_seconds: 0.,
            grade: None,
            ssao_camera: None,
        });
        assert_eq!(default_settings.tint, [1., 1., 1., 0.]);

        post.tint = [0.9, 0.8, 0.7];
        post.bloom.knee = 0.5;
        let soft_settings = ToneSettings::new(&ToneParams {
            post: &post,
            exposure: 1.,
            hdr: true,
            time_seconds: 0.,
            grade: None,
            ssao_camera: None,
        });
        assert_eq!(soft_settings.tint, [0.9, 0.8, 0.7, 0.5]);
    }

    #[test]
    fn wave17_dof_and_contact_shadow_settings_packing_and_bypass() {
        let vp = glam::Mat4::perspective_rh(60_f32.to_radians(), 1.0, 0.5, 100.0)
            * glam::Mat4::look_at_rh(glam::Vec3::new(0., 2., 5.), glam::Vec3::ZERO, glam::Vec3::Y);
        let cam = SsaoCamera {
            inverse_view_projection: vp.inverse().to_cols_array_2d(),
            eye: [0., 2., 5.],
            forward: (glam::Vec3::ZERO - glam::Vec3::new(0., 2., 5.))
                .normalize()
                .to_array(),
            pixels_per_meter: 120.,
            perspective: true,
        };

        // Disabled DoF + contact shadows keep camera/uniform lanes zeroed (bit-exact bypass).
        let default_post = PostProcessSettings::default();
        let bypassed = ToneSettings::new(&ToneParams {
            post: &default_post,
            exposure: 1.,
            hdr: true,
            time_seconds: 0.,
            grade: None,
            ssao_camera: Some(cam),
        });
        assert_eq!(bypassed.dof, [0.; 4]);
        assert_eq!(bypassed.contact, [0.; 4]);
        assert_eq!(bypassed.contact_sun, [0.; 4]);
        assert_eq!(bypassed.ssao_vp, [[0.; 4]; 4]);
        assert_eq!(bypassed.ssao_inv_vp, [[0.; 4]; 4]);

        // Enabling DoF alone packs dof + camera without activating SSAO or contact shadows.
        let mut dof_post = PostProcessSettings::default();
        dof_post.dof.enabled = true;
        dof_post.dof.focus_distance = 10.0;
        dof_post.dof.focus_range = 3.5;
        dof_post.dof.max_blur = 5.0;
        let dof_settings = ToneSettings::new(&ToneParams {
            post: &dof_post,
            exposure: 1.,
            hdr: true,
            time_seconds: 0.,
            grade: None,
            ssao_camera: Some(cam),
        });
        assert_eq!(dof_settings.dof, [10.0, 3.5, 5.0, 1.0]);
        assert_eq!(dof_settings.ssao, [0.; 4]);
        assert_eq!(dof_settings.contact, [0.; 4]);
        assert_eq!(dof_settings.ssao_eye, [0., 2., 5., 0.]);
        assert_eq!(dof_settings.ssao_inv_vp, cam.inverse_view_projection);

        // Enabling contact shadows alone recovers VP from inv_vp by default and normalizes sun_dir.
        let mut contact_post = PostProcessSettings::default();
        contact_post.contact_shadows.enabled = true;
        contact_post.contact_shadows.length = 0.6;
        contact_post.contact_shadows.thickness = 0.1;
        contact_post.contact_shadows.intensity = 0.8;
        let contact_default_sun = ToneSettings::new(&ToneParams {
            post: &contact_post,
            exposure: 1.,
            hdr: true,
            time_seconds: 0.,
            grade: None,
            ssao_camera: Some(cam),
        });
        assert_eq!(contact_default_sun.contact, [0.6, 0.1, 0.8, 1.0]);
        assert_eq!(contact_default_sun.ssao, [0.; 4]);
        assert_eq!(contact_default_sun.dof, [0.; 4]);
        let sun_len = glam::Vec3::from_slice(&contact_default_sun.contact_sun[..3]).length();
        assert!((sun_len - 1.0).abs() < 1e-5);
        let recovered_vp = glam::Mat4::from_cols_array_2d(&contact_default_sun.ssao_vp);
        for (a, b) in recovered_vp
            .to_cols_array()
            .iter()
            .zip(vp.to_cols_array().iter())
        {
            assert!((a - b).abs() < 1e-4, "recovered VP mismatch: {a} vs {b}");
        }

        // Explicit sun_dir and VP override defaults cleanly.
        let explicit = ToneSettings::new_with_lighting(
            &ToneParams {
                post: &contact_post,
                exposure: 1.,
                hdr: true,
                time_seconds: 0.,
                grade: None,
                ssao_camera: Some(cam),
            },
            [3.0, 4.0, 0.0],
            Some(vp.to_cols_array_2d()),
        );
        assert!((explicit.contact_sun[0] - 0.6).abs() < 1e-5);
        assert!((explicit.contact_sun[1] - 0.8).abs() < 1e-5);
        assert!((explicit.contact_sun[2]).abs() < 1e-5);
        assert_eq!(explicit.ssao_vp, vp.to_cols_array_2d());

        // Zero max_blur / zero intensity remain bypassed.
        let mut zero_post = PostProcessSettings::default();
        zero_post.dof.enabled = true;
        zero_post.dof.max_blur = 0.0;
        zero_post.contact_shadows.enabled = true;
        zero_post.contact_shadows.intensity = 0.0;
        let zero_settings = ToneSettings::new(&ToneParams {
            post: &zero_post,
            exposure: 1.,
            hdr: true,
            time_seconds: 0.,
            grade: None,
            ssao_camera: Some(cam),
        });
        assert_eq!(zero_settings.dof, [0.; 4]);
        assert_eq!(zero_settings.contact, [0.; 4]);
    }

    #[test]
    fn wave17_tone_wgsl_validates_for_webgpu_and_webgl2_glsl_es_300() {
        let source = program_shader::TONE;
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|err| panic!("{}", err.emit_to_string(source)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("tone.wgsl must validate under WebGPU/WebGL2 capabilities");
        assert!(
            module
                .entry_points
                .iter()
                .any(|e| e.name == "ssao_raw_fragment")
        );
        assert!(
            module
                .entry_points
                .iter()
                .any(|e| e.name == "tone_fragment")
        );
        for entry in &module.entry_points {
            let mut glsl = String::new();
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
                &mut glsl,
                &module,
                &info,
                &options,
                &pipeline,
                naga::proc::BoundsCheckPolicies::default(),
            )
            .expect("naga GLSL ES 300 writer init failed");
            writer.write().expect("naga GLSL ES 300 write failed");
            assert!(
                !glsl.is_empty(),
                "GLSL ES 300 output for {} was empty",
                entry.name
            );
        }
    }

    #[cfg(feature = "native")]
    fn native_test_device() -> (wgpu::Device, wgpu::Queue) {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .expect("native GPU adapter required for tone Metal tests");
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("Tone native test device"),
            required_features: wgpu::Features::empty(),
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
        }))
        .expect("native GPU device creation failed")
    }

    #[cfg(feature = "native")]
    fn pack_depth_rgba8(depth: f32) -> [u8; 4] {
        let q = (depth.clamp(0.0, 1.0) * 16_777_215.0).round() as u32;
        [
            ((q >> 16) & 0xff) as u8,
            ((q >> 8) & 0xff) as u8,
            (q & 0xff) as u8,
            255,
        ]
    }

    #[cfg(feature = "native")]
    fn run_tone_test_pass(
        size: u32,
        scene_rgba: &[u8],
        depth_rgba: &[u8],
        params: &ToneParams<'_>,
        sun_dir: [f32; 3],
        vp: Option<[[f32; 4]; 4]>,
    ) -> (Vec<u8>, usize) {
        let (device, queue) = native_test_device();
        let make_tex = |label, dim, format, extra: wgpu::TextureUsages| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: dim,
                    height: dim,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | extra,
                view_formats: &[],
            })
        };
        let half = (size / 2).max(1);
        let scene = make_tex(
            "scene",
            size,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::COPY_DST,
        );
        let depth = make_tex(
            "depth",
            size,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::COPY_DST,
        );
        let bloom_a = make_tex(
            "bloom_a",
            half,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::empty(),
        );
        let bloom_b = make_tex(
            "bloom_b",
            half,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::empty(),
        );
        let ssao_a = make_tex(
            "ssao_a",
            half,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::empty(),
        );
        let ssao_b = make_tex(
            "ssao_b",
            half,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::empty(),
        );
        let tone_tex = make_tex("tone", size, DISPLAY_FORMAT, wgpu::TextureUsages::COPY_SRC);
        let aa_tex = make_tex("aa", size, DISPLAY_FORMAT, wgpu::TextureUsages::COPY_SRC);

        let upload = |tex: &wgpu::Texture, data: &[u8]| {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size * 4),
                    rows_per_image: Some(size),
                },
                wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 1,
                },
            );
        };
        upload(&scene, scene_rgba);
        upload(&depth, depth_rgba);

        let scene_view = scene.create_view(&Default::default());
        let depth_view = depth.create_view(&Default::default());
        let bloom_a_view = bloom_a.create_view(&Default::default());
        let bloom_b_view = bloom_b.create_view(&Default::default());
        let ssao_a_view = ssao_a.create_view(&Default::default());
        let ssao_b_view = ssao_b.create_view(&Default::default());
        let tone_view = tone_tex.create_view(&Default::default());
        let aa_view = aa_tex.create_view(&Default::default());

        let tone = Tone::new(&device, false);
        let bindings = tone.bind(
            &device,
            Textures {
                scene: &scene_view,
                bloom_a: &bloom_a_view,
                bloom_b: &bloom_b_view,
                ssao_a: &ssao_a_view,
                ssao_b: &ssao_b_view,
                depth: &depth_view,
                tone: &tone_view,
                antialiased: &aa_view,
            },
        );
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Tone GPU test encoder"),
        });
        let passes =
            tone.process_with_lighting(&queue, &mut encoder, &bindings, params, sun_dir, vp);

        let readback_bytes = (size * size * 4) as u64;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Tone GPU test readback"),
            size: readback_bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &tone_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size * 4),
                    rows_per_image: Some(size),
                },
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range().unwrap().to_vec();
        readback.unmap();
        (data, passes)
    }

    #[cfg(feature = "native")]
    #[test]
    fn wave17_live_gpu_bokeh_dof_blurs_out_of_focus_and_preserves_sharp_focus() {
        const SIZE: u32 = 64;
        let eye = glam::Vec3::ZERO;
        let forward = glam::Vec3::NEG_Z;
        let vp = glam::Mat4::perspective_rh(60_f32.to_radians(), 1.0, 0.5, 100.0)
            * glam::Mat4::look_at_rh(eye, eye + forward, glam::Vec3::Y);
        let ndc_depth_at = |dist: f32| {
            let clip = vp * glam::Vec4::new(0.0, 0.0, -dist, 1.0);
            clip.z / clip.w
        };
        let near_focus_depth = pack_depth_rgba8(ndc_depth_at(8.0));
        let far_blur_depth = pack_depth_rgba8(ndc_depth_at(30.0));

        let mut scene_rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
        let mut depth_rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
        for y in 0..SIZE {
            for x in 0..SIZE {
                let idx = ((y * SIZE + x) * 4) as usize;
                let color = if x < SIZE / 2 {
                    [10, 10, 10, 255]
                } else {
                    [240, 240, 240, 255]
                };
                scene_rgba[idx..idx + 4].copy_from_slice(&color);
                let packed = if y < SIZE / 2 {
                    near_focus_depth
                } else {
                    far_blur_depth
                };
                depth_rgba[idx..idx + 4].copy_from_slice(&packed);
            }
        }
        let cam = SsaoCamera {
            inverse_view_projection: vp.inverse().to_cols_array_2d(),
            eye: eye.to_array(),
            forward: forward.to_array(),
            pixels_per_meter: SIZE as f32 / (2.0 * (30_f32.to_radians()).tan()),
            perspective: true,
        };

        let mut baseline_post = PostProcessSettings {
            tone_mapping: ToneMapping::None,
            ..Default::default()
        };
        let (baseline, base_passes) = run_tone_test_pass(
            SIZE,
            &scene_rgba,
            &depth_rgba,
            &ToneParams {
                post: &baseline_post,
                exposure: 1.,
                hdr: false,
                time_seconds: 0.,
                grade: None,
                ssao_camera: Some(cam),
            },
            DEFAULT_CONTACT_SUN_DIR,
            Some(vp.to_cols_array_2d()),
        );
        assert_eq!(base_passes, 1);

        baseline_post.dof.enabled = true;
        baseline_post.dof.focus_distance = 8.0;
        baseline_post.dof.focus_range = 2.0;
        baseline_post.dof.max_blur = 6.0;
        let (blurred, dof_passes) = run_tone_test_pass(
            SIZE,
            &scene_rgba,
            &depth_rgba,
            &ToneParams {
                post: &baseline_post,
                exposure: 1.,
                hdr: false,
                time_seconds: 0.,
                grade: None,
                ssao_camera: Some(cam),
            },
            DEFAULT_CONTACT_SUN_DIR,
            Some(vp.to_cols_array_2d()),
        );
        assert_eq!(
            dof_passes, 1,
            "DoF runs inline in tone_fragment without extra passes"
        );

        let px = |buf: &[u8], x: u32, y: u32| buf[((y * SIZE + x) * 4) as usize];
        // In-focus top half stays bit-exact with disabled baseline across the sharp edge.
        let sharp_left = px(&blurred, 31, 16);
        let sharp_right = px(&blurred, 32, 16);
        assert_eq!(sharp_left, px(&baseline, 31, 16));
        assert_eq!(sharp_right, px(&baseline, 32, 16));
        assert!(
            sharp_right.saturating_sub(sharp_left) > 180,
            "in-focus edge must stay crisp: left={sharp_left}, right={sharp_right}"
        );

        // Out-of-focus bottom half blurs across the edge (left rises, right drops).
        let blur_left = px(&blurred, 31, 48);
        let blur_right = px(&blurred, 32, 48);
        assert!(
            blur_left > sharp_left + 40,
            "out-of-focus dark edge pixel should brighten from bokeh gather: blur_left={blur_left}, sharp_left={sharp_left}"
        );
        assert!(
            blur_right + 20 < sharp_right,
            "out-of-focus bright edge pixel should soften from bokeh gather: blur_right={blur_right}, sharp_right={sharp_right}"
        );
        assert!(
            blur_right.saturating_sub(blur_left) + 60 < sharp_right.saturating_sub(sharp_left),
            "out-of-focus edge jump ({blur_left}..{blur_right}) must be much softer than in-focus ({sharp_left}..{sharp_right})"
        );
    }

    #[cfg(feature = "native")]
    #[test]
    fn wave17_live_gpu_contact_shadows_darken_occluded_seam_vs_open_floor() {
        const SIZE: u32 = 64;
        let eye = glam::Vec3::new(0.0, 2.5, 4.0);
        let target = glam::Vec3::ZERO;
        let forward = (target - eye).normalize();
        let vp = glam::Mat4::perspective_rh(45_f32.to_radians(), 1.0, 0.2, 50.0)
            * glam::Mat4::look_at_rh(eye, target, glam::Vec3::Y);
        let inv_vp = vp.inverse();
        let sun_dir = glam::Vec3::new(0.85, 0.52, 0.0).normalize();

        // Thin vertical occluder slab on the floor at x in [0.12, 0.50], y in [0.0, 0.55], z in [-0.08, 0.08].
        let box_min = glam::Vec3::new(0.12, 0.0, -0.08);
        let box_max = glam::Vec3::new(0.50, 0.55, 0.08);
        let intersect_aabb = |origin: glam::Vec3, dir: glam::Vec3| -> Option<f32> {
            let mut t_min = 0.0_f32;
            let mut t_max = f32::INFINITY;
            for axis in 0..3 {
                let o = origin[axis];
                let d = dir[axis];
                if d.abs() < 1e-6 {
                    if o < box_min[axis] || o > box_max[axis] {
                        return None;
                    }
                } else {
                    let inv_d = 1.0 / d;
                    let mut t0 = (box_min[axis] - o) * inv_d;
                    let mut t1 = (box_max[axis] - o) * inv_d;
                    if t0 > t1 {
                        std::mem::swap(&mut t0, &mut t1);
                    }
                    t_min = t_min.max(t0);
                    t_max = t_max.min(t1);
                    if t_min > t_max {
                        return None;
                    }
                }
            }
            (t_min > 0.0).then_some(t_min)
        };

        let mut scene_rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
        let mut depth_rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
        for y in 0..SIZE {
            for x in 0..SIZE {
                let idx = ((y * SIZE + x) * 4) as usize;
                scene_rgba[idx..idx + 4].copy_from_slice(&[200, 200, 200, 255]);
                let uv_x = (x as f32 + 0.5) / SIZE as f32;
                let uv_y = (y as f32 + 0.5) / SIZE as f32;
                let ndc_x = uv_x * 2.0 - 1.0;
                let ndc_y = 1.0 - uv_y * 2.0;
                let far_h = inv_vp * glam::Vec4::new(ndc_x, ndc_y, 1.0, 1.0);
                let far_w = far_h.truncate() / far_h.w;
                let dir = (far_w - eye).normalize();
                let mut best_t = f32::INFINITY;
                if dir.y < -1e-5 {
                    let t_floor = -eye.y / dir.y;
                    if t_floor > 0.0 {
                        best_t = best_t.min(t_floor);
                    }
                }
                if let Some(t_box) = intersect_aabb(eye, dir) {
                    best_t = best_t.min(t_box);
                }
                let depth_ndc = if best_t.is_finite() {
                    let hit = eye + dir * best_t;
                    let clip = vp * hit.extend(1.0);
                    clip.z / clip.w
                } else {
                    1.0
                };
                depth_rgba[idx..idx + 4].copy_from_slice(&pack_depth_rgba8(depth_ndc));
            }
        }

        let project_px = |p: glam::Vec3| -> (u32, u32) {
            let clip = vp * p.extend(1.0);
            let ndc = clip.truncate() / clip.w;
            let u = ndc.x * 0.5 + 0.5;
            let v = 0.5 - ndc.y * 0.5;
            (
                (u * SIZE as f32).floor().clamp(0.0, (SIZE - 1) as f32) as u32,
                (v * SIZE as f32).floor().clamp(0.0, (SIZE - 1) as f32) as u32,
            )
        };
        let (shadow_x, shadow_y) = project_px(glam::Vec3::new(-0.04, 0.0, 0.0));
        let (open_x, open_y) = project_px(glam::Vec3::new(-1.1, 0.0, 0.0));

        let cam = SsaoCamera {
            inverse_view_projection: inv_vp.to_cols_array_2d(),
            eye: eye.to_array(),
            forward: forward.to_array(),
            pixels_per_meter: SIZE as f32 / (2.0 * (22.5_f32.to_radians()).tan()),
            perspective: true,
        };

        let mut post = PostProcessSettings {
            tone_mapping: ToneMapping::None,
            ..Default::default()
        };
        let (baseline, base_passes) = run_tone_test_pass(
            SIZE,
            &scene_rgba,
            &depth_rgba,
            &ToneParams {
                post: &post,
                exposure: 1.,
                hdr: false,
                time_seconds: 0.,
                grade: None,
                ssao_camera: Some(cam),
            },
            sun_dir.to_array(),
            Some(vp.to_cols_array_2d()),
        );
        assert_eq!(base_passes, 1);

        post.contact_shadows.enabled = true;
        post.contact_shadows.length = 0.85;
        post.contact_shadows.thickness = 0.22;
        post.contact_shadows.intensity = 0.85;
        let (shadowed, contact_passes) = run_tone_test_pass(
            SIZE,
            &scene_rgba,
            &depth_rgba,
            &ToneParams {
                post: &post,
                exposure: 1.,
                hdr: false,
                time_seconds: 0.,
                grade: None,
                ssao_camera: Some(cam),
            },
            sun_dir.to_array(),
            Some(vp.to_cols_array_2d()),
        );
        assert_eq!(
            contact_passes, 4,
            "contact shadows reuse the 3 half-res SSAO passes + tone pass"
        );

        let px = |buf: &[u8], x: u32, y: u32| buf[((y * SIZE + x) * 4) as usize];
        let base_seam = px(&baseline, shadow_x, shadow_y);
        let base_open = px(&baseline, open_x, open_y);
        assert_eq!(base_seam, base_open, "disabled baseline must be uniform");

        let seam_luma = px(&shadowed, shadow_x, shadow_y);
        let open_luma = px(&shadowed, open_x, open_y);
        assert!(
            open_luma >= base_open.saturating_sub(2),
            "unoccluded floor must stay bright: open={open_luma}, baseline={base_open}"
        );
        assert!(
            seam_luma + 30 < open_luma,
            "contact-shadowed floor seam must darken measurably vs open floor: seam={seam_luma} at ({shadow_x},{shadow_y}), open={open_luma} at ({open_x},{open_y})"
        );
    }
}
