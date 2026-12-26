//! LUT grading and the palette-exact receipt (`docs/pixel-presentation.md`, "Tone,
//! palette exactness and LUTs"). A LUT is an ordinary admitted texture; the grade pass
//! (`lut_fragment` in `tone.wgsl`) reads its raw bytes with `textureLoad`, through the
//! `Rgba8Unorm` view every texture asset already has, so no copy is made here.
//!
//! The strip layout, which a LUT generator must write: a cube of edge `N` (16 or 32) is
//! an `N² × N` image, row 0 at the top; the texel for the sRGB-encoded channel indices
//! `(r, g, b)` is `x = b·N + r`, `y = g`. A channel byte `v` indexes
//! `round(v/255 · (N − 1))` (`nearest`) or interpolates the eight surrounding grid
//! points (`linear`). `dither` takes LUT B instead of LUT A at an internal pixel `(x, y)`
//! (internal-image coordinates: overscan excluded) when the 4×4 Bayer value
//! `bayer(x mod 4, y mod 4)` is below `round(blend · 16)`; `mix` interpolates.
//! The functions below are the CPU reference the shader is tested against.
use super::TextureAsset;
use super::interner::{AssetMap, TextureId};
use super::post::{Accumulation, fullscreen_pipeline};
use super::program_shader;
use engine_model::{
    LUT_DITHER_STEPS, LutBlendMode, LutFilter, LutPreset, LutSettings, PostProcessSettings,
    ToneMapping,
};
use serde_json::{Value, json};
use std::{cell::Cell, rc::Rc};

pub(super) const LUT_UNPACK_3D_WGSL: &str = include_str!("lut_unpack_3d.wgsl");

/// Bind groups kept for the most recent texture pairs; a dormant night strip keeps its
/// pair across frames, and replaced textures fall out of the list.
const CACHED_PAIRS: usize = 4;

/// `round(blend · 16)`: how many of the 16 pattern cells take LUT B.
pub(super) fn dither_steps(blend: f32) -> u32 {
    (blend * LUT_DITHER_STEPS as f32).round() as u32
}

/// `capabilities_json()["tone"]["palette_exact"]`: the output of an unlit sRGB palette
/// colour is that colour, byte for byte. It needs no curve, nothing that scales or
/// shifts a colour (post and environment exposure, saturation, contrast, tint, bloom,
/// FXAA), a scene target that stores it exactly (not the 8-bit linear one) and a grade
/// that only selects between strips (a `nearest` LUT with `dither`); that the strips
/// map palette colours to palette colours is the author's responsibility.
pub(super) fn palette_exact(
    post: &PostProcessSettings,
    environment_exposure: f32,
    accumulation: Accumulation,
) -> bool {
    post.tone_mapping == ToneMapping::None
        && accumulation != Accumulation::Rgba8Unorm
        && post.exposure == 1.
        && environment_exposure == 1.
        && post.saturation == 1.
        && post.contrast == 1.
        && post.tint == [1.; 3]
        && !post.bloom.enabled
        && !post.fxaa
        && post.vignette == 0.
        && post.chromatic_aberration == 0.
        && post.film_grain == 0.
        && post.crt_scanlines == 0.
        && !(post.ssao.enabled && post.ssao.intensity > 0.)
        && post.lut_preset.is_none()
        && post.lut.as_ref().is_none_or(|lut| {
            lut.filter == LutFilter::Nearest && lut.blend_mode == LutBlendMode::Dither
        })
}

/// `capabilities_json()["tone"]`.
pub(super) fn receipt(
    post: &PostProcessSettings,
    environment_exposure: f32,
    accumulation: Accumulation,
) -> Value {
    json!({
        "tone_mapping": post.tone_mapping,
        "accumulation": accumulation.name(),
        "palette_exact": palette_exact(post, environment_exposure, accumulation),
        "lut_preset": post.lut_preset,
        "lut": post.lut.as_ref().map(|lut| json!({
            "size": lut.size,
            "filter": lut.filter,
            "blend_mode": lut.blend_mode,
            "blend_q": match lut.blend_mode {
                LutBlendMode::Dither => dither_steps(lut.blend) as f32 / LUT_DITHER_STEPS as f32,
                LutBlendMode::Mix => lut.blend,
            },
        })),
    })
}

const PRESET_LUT_SIZE: u32 = 16;

fn preset_slot(preset: LutPreset) -> Option<usize> {
    match preset {
        LutPreset::None => None,
        LutPreset::CinematicWarm => Some(0),
        LutPreset::CoolNoir => Some(1),
        LutPreset::VibrantArcade => Some(2),
        LutPreset::GoldenHour => Some(3),
        LutPreset::CrispDaylight => Some(4),
    }
}

fn s_curve(v: f32, amount: f32) -> f32 {
    let x = v.clamp(0.0, 1.0);
    let smooth = x * x * (3.0 - 2.0 * x);
    x + (smooth - x) * amount
}

fn apply_saturation(rgb: [f32; 3], factor: f32) -> [f32; 3] {
    let luma = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    [
        luma + (rgb[0] - luma) * factor,
        luma + (rgb[1] - luma) * factor,
        luma + (rgb[2] - luma) * factor,
    ]
}

fn apply_split_tone(rgb: [f32; 3], shadow: [f32; 3], highlight: [f32; 3]) -> [f32; 3] {
    let luma = (0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]).clamp(0.0, 1.0);
    let sh = (1.0 - luma) * (1.0 - luma);
    let hi = luma * luma;
    [
        rgb[0] + shadow[0] * sh + highlight[0] * hi,
        rgb[1] + shadow[1] * sh + highlight[1] * hi,
        rgb[2] + shadow[2] * sh + highlight[2] * hi,
    ]
}

fn grade_preset_rgb(preset: LutPreset, rgb: [f32; 3]) -> [f32; 3] {
    match preset {
        LutPreset::None => rgb,
        LutPreset::CinematicWarm => {
            let curved = rgb.map(|c| s_curve(c, 0.18));
            let sat = apply_saturation(curved, 1.06);
            apply_split_tone(sat, [-0.045, 0.015, 0.055], [0.085, 0.035, -0.055])
        }
        LutPreset::CoolNoir => {
            let curved = rgb.map(|c| s_curve((c - 0.015).max(0.0) * 1.02, 0.30));
            let sat = apply_saturation(curved, 0.58);
            apply_split_tone(sat, [-0.03, 0.005, 0.075], [-0.02, 0.01, 0.04])
        }
        LutPreset::VibrantArcade => {
            let curved = rgb.map(|c| s_curve(c, 0.22));
            let sat = apply_saturation(curved, 1.38);
            apply_split_tone(sat, [0.0, 0.0, 0.015], [0.025, 0.015, 0.03])
        }
        LutPreset::GoldenHour => {
            let curved = rgb.map(|c| s_curve(c, 0.14));
            let sat = apply_saturation(curved, 1.12);
            apply_split_tone(sat, [0.03, -0.01, 0.02], [0.11, 0.045, -0.085])
        }
        LutPreset::CrispDaylight => {
            let lifted = rgb.map(|c| s_curve(c * 0.975 + 0.025, 0.12));
            let sat = apply_saturation(lifted, 1.05);
            apply_split_tone(sat, [-0.015, 0.015, 0.045], [0.02, 0.025, 0.03])
        }
    }
}

/// Deterministic pure-Rust 16³ (256×16 RGBA8) sRGB strip synthesizer for built-in presets.
pub(super) fn synthesize_preset_strip(preset: LutPreset) -> Vec<u8> {
    let n = PRESET_LUT_SIZE;
    let width = n * n;
    let mut strip = vec![255u8; (width * n * 4) as usize];
    let inv = 1.0 / (n - 1) as f32;
    for b in 0..n {
        for g in 0..n {
            for r in 0..n {
                let graded =
                    grade_preset_rgb(preset, [r as f32 * inv, g as f32 * inv, b as f32 * inv]);
                let x = b * n + r;
                let y = g;
                let at = ((y * width + x) * 4) as usize;
                strip[at] = (graded[0].clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u8;
                strip[at + 1] = (graded[1].clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u8;
                strip[at + 2] = (graded[2].clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u8;
            }
        }
    }
    strip
}

/// Deterministic pure-Rust 16³ (16×16×16 RGBA8) 3D volume synthesizer for built-in presets,
/// consumed by hardware `texture_3d<f32>` trilinear LUT sampling on native/WebGPU.
pub(super) fn synthesize_preset_volume_3d(preset: LutPreset) -> Vec<u8> {
    let n = PRESET_LUT_SIZE;
    let mut vol = vec![255u8; (n * n * n * 4) as usize];
    let inv = 1.0 / (n - 1) as f32;
    for b in 0..n {
        for g in 0..n {
            for r in 0..n {
                let graded =
                    grade_preset_rgb(preset, [r as f32 * inv, g as f32 * inv, b as f32 * inv]);
                let at = (((b * n + g) * n + r) * 4) as usize;
                vol[at] = (graded[0].clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u8;
                vol[at + 1] = (graded[1].clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u8;
                vol[at + 2] = (graded[2].clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u8;
            }
        }
    }
    vol
}

/// Hardware `texture_3d<f32>` specialization of `program_shader::tone_filtered()`.
/// Replaces the 8-tap manual 2D strip trilinear lerp with a single hardware trilinear
/// `textureSampleLevel` while preserving exact `textureLoad` integer indexing for `nearest`.
pub(super) fn tone_filtered_3d_lut() -> String {
    let base = program_shader::tone_filtered();
    let with_bindings = base.replacen(
        "@group(1) @binding(0) var lut_a: texture_2d<f32>;\n@group(1) @binding(1) var lut_b: texture_2d<f32>;",
        "@group(1) @binding(0) var lut_a: texture_3d<f32>;\n@group(1) @binding(1) var lut_b: texture_3d<f32>;\n@group(1) @binding(2) var lut_sampler: sampler;",
        1,
    );
    debug_assert!(
        with_bindings.contains("var lut_a: texture_3d<f32>;"),
        "tone.wgsl 2D LUT binding anchor must match"
    );
    const LUT_2D_FN_ANCHOR: &str = r#"fn lut_texel(lut: texture_2d<f32>, size: i32, index: vec3<i32>) -> vec3<f32> {
    return textureLoad(lut,vec2<i32>(index.z*size+index.x,index.y),0).rgb;
}
// `color` is sRGB-encoded in 0..1; the result is the strip's encoded colour.
fn lut_lookup(lut: texture_2d<f32>, color: vec3<f32>) -> vec3<f32> {
    let size = i32(settings.lut.x);
    let top = vec3<i32>(size-1);
    let position = color*f32(size-1);
    if settings.lut.y > 0.5 {
        let base = floor(position);
        let weight = position-base;
        let low = min(vec3<i32>(base),top);
        let high = min(low+vec3<i32>(1),top);
        let c000 = lut_texel(lut,size,vec3(low.x,low.y,low.z));
        let c100 = lut_texel(lut,size,vec3(high.x,low.y,low.z));
        let c010 = lut_texel(lut,size,vec3(low.x,high.y,low.z));
        let c110 = lut_texel(lut,size,vec3(high.x,high.y,low.z));
        let c001 = lut_texel(lut,size,vec3(low.x,low.y,high.z));
        let c101 = lut_texel(lut,size,vec3(high.x,low.y,high.z));
        let c011 = lut_texel(lut,size,vec3(low.x,high.y,high.z));
        let c111 = lut_texel(lut,size,vec3(high.x,high.y,high.z));
        let near = mix(mix(c000,c100,weight.x),mix(c010,c110,weight.x),weight.y);
        let far = mix(mix(c001,c101,weight.x),mix(c011,c111,weight.x),weight.y);
        return mix(near,far,weight.z);
    }
    return lut_texel(lut,size,min(vec3<i32>(floor(position+vec3(0.5))),top));
}"#;
    const LUT_3D_FN_REPLACEMENT: &str = r#"// `color` is sRGB-encoded in 0..1; hardware trilinear 3D LUT sampling (1 tap).
fn lut_lookup(lut: texture_3d<f32>, color: vec3<f32>) -> vec3<f32> {
    let size = max(settings.lut.x, 2.0);
    if settings.lut.y > 0.5 {
        let uvw = (color * (size - 1.0) + vec3<f32>(0.5)) / size;
        return textureSampleLevel(lut, lut_sampler, uvw, 0.0).rgb;
    }
    let top = vec3<i32>(i32(size) - 1);
    let coord = clamp(vec3<i32>(floor(color * (size - 1.0) + vec3<f32>(0.5))), vec3<i32>(0), top);
    return textureLoad(lut, coord, 0).rgb;
}"#;
    let out = with_bindings.replacen(LUT_2D_FN_ANCHOR, LUT_3D_FN_REPLACEMENT, 1);
    debug_assert!(
        out.contains("textureSampleLevel(lut, lut_sampler, uvw, 0.0)"),
        "tone.wgsl 2D lut_lookup anchor must match"
    );
    out
}

struct PresetEntry {
    _texture: wgpu::Texture,
    group: wgpu::BindGroup,
}

struct Lut3dUnpack {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    sampler: wgpu::Sampler,
}

/// Deferred one-shot GPU unpack of custom 2D LUT strip(s) into cached `texture_3d<f32>` volumes.
#[derive(Clone)]
pub(super) struct PendingLut3dUnpack {
    uploaded: Rc<Cell<bool>>,
    size: u32,
    group_a: wgpu::BindGroup,
    group_b: Option<wgpu::BindGroup>,
}

struct CachedLutPair {
    src_a: wgpu::TextureView,
    src_b: wgpu::TextureView,
    size: u32,
    _vol_a: Option<wgpu::Texture>,
    _vol_b: Option<wgpu::Texture>,
    group: wgpu::BindGroup,
    pending_unpack: Option<PendingLut3dUnpack>,
}

/// The grade pass's uniform values and the strip/3D textures it reads.
#[derive(Clone)]
pub(super) struct Grade {
    pub group: wgpu::BindGroup,
    /// Cube size, 1 for linear filtering, 0 one strip / 1 dither / 2 mix, blend.
    pub settings: [f32; 4],
    /// Overscan of the target being graded, in internal pixels: 0 except for the
    /// primary target in pixel mode.
    pub overscan: u32,
    /// One-shot 2D-strip -> 3D-volume unpack job for custom LUT textures on native/WebGPU.
    pub pending_unpack: Option<PendingLut3dUnpack>,
}

/// Pipeline, layout and bind-group cache of the fused tone + LUT grade pass.
pub(super) struct Pipeline {
    pub pipeline: wgpu::RenderPipeline,
    pipeline_surface: Option<wgpu::RenderPipeline>,
    textures: wgpu::BindGroupLayout,
    groups: Vec<CachedLutPair>,
    presets: [Option<PresetEntry>; 5],
    unpack_3d: Option<Lut3dUnpack>,
}

impl Pipeline {
    /// `tone` is the layout of group 0 (source image, bloom image, settings, depth, ssao,
    /// and optional linear sampler).
    pub fn new(
        device: &wgpu::Device,
        tone: &wgpu::BindGroupLayout,
        shader: &wgpu::ShaderModule,
        surface_format: wgpu::TextureFormat,
        use_3d_lut: bool,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let (textures, lut_shader, unpack_3d) = if use_3d_lut {
            let vol = |binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D3,
                    multisampled: false,
                },
                count: None,
            };
            let textures = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Hardware 3D LUT volumes + sampler"),
                entries: &[
                    vol(0),
                    vol(1),
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
            let shader_3d = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Fused tone + hardware 3D LUT grade"),
                source: wgpu::ShaderSource::Wgsl(tone_filtered_3d_lut().into()),
            });
            let unpack_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("2D LUT strip to 3D volume unpack"),
                source: wgpu::ShaderSource::Wgsl(LUT_UNPACK_3D_WGSL.into()),
            });
            let unpack_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("LUT 2D->3D unpack layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::StorageTexture {
                            access: wgpu::StorageTextureAccess::WriteOnly,
                            format: wgpu::TextureFormat::Rgba8Unorm,
                            view_dimension: wgpu::TextureViewDimension::D3,
                        },
                        count: None,
                    },
                ],
            });
            let unpack_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("LUT 2D->3D unpack pipeline layout"),
                bind_group_layouts: &[Some(&unpack_layout)],
                immediate_size: 0,
            });
            let unpack_pipeline =
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("LUT 2D->3D unpack compute pipeline"),
                    layout: Some(&unpack_pl),
                    module: &unpack_shader,
                    entry_point: Some("unpack_lut_strip_to_3d"),
                    compilation_options: Default::default(),
                    cache: pipeline_cache,
                });
            let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("Hardware 3D LUT trilinear clamp sampler"),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Nearest,
                ..Default::default()
            });
            (
                textures,
                Some(shader_3d),
                Some(Lut3dUnpack {
                    layout: unpack_layout,
                    pipeline: unpack_pipeline,
                    sampler,
                }),
            )
        } else {
            let strip = |binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            };
            let textures = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("LUT strips"),
                entries: &[strip(0), strip(1)],
            });
            (textures, None, None)
        };
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Fused tone + LUT grade pipeline"),
            bind_group_layouts: &[Some(tone), Some(&textures)],
            immediate_size: 0,
        });
        let active_shader = lut_shader.as_ref().unwrap_or(shader);
        let make = |format| {
            fullscreen_pipeline(
                device,
                &layout,
                active_shader,
                "tone_graded_fragment",
                format,
                false,
                pipeline_cache,
            )
        };
        let pipeline = make(super::post::DISPLAY_FORMAT);
        let pipeline_surface =
            (surface_format != super::post::DISPLAY_FORMAT).then(|| make(surface_format));
        Self {
            pipeline,
            pipeline_surface,
            textures,
            groups: Vec::new(),
            presets: [const { None }; 5],
            unpack_3d,
        }
    }

    #[inline]
    pub fn uses_3d_lut(&self) -> bool {
        self.unpack_3d.is_some()
    }

    #[inline]
    pub fn bind_group_layout(&self) -> &wgpu::BindGroupLayout {
        &self.textures
    }

    /// Execute any pending one-shot 2D-strip -> 3D-volume unpack before grading reads the volume.
    pub fn ensure_unpacked(&self, encoder: &mut wgpu::CommandEncoder, grade: &Grade) {
        let Some(unpack) = &self.unpack_3d else {
            return;
        };
        let Some(pending) = &grade.pending_unpack else {
            return;
        };
        if pending.uploaded.get() {
            return;
        }
        let wg = pending.size.div_ceil(4);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Unpack 2D LUT strip into hardware 3D texture"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&unpack.pipeline);
            pass.set_bind_group(0, &pending.group_a, &[]);
            pass.dispatch_workgroups(wg, wg, wg);
            if let Some(group_b) = &pending.group_b {
                pass.set_bind_group(0, group_b, &[]);
                pass.dispatch_workgroups(wg, wg, wg);
            }
        }
        pending.uploaded.set(true);
    }

    pub fn pipeline_for_direct(&self) -> &wgpu::RenderPipeline {
        self.pipeline_surface.as_ref().unwrap_or(&self.pipeline)
    }

    /// Lazily upload and cache a built-in procedural 16³ LUT (hardware 3D texture on
    /// native/WebGPU, 2D strip on WebGL2; zero per-frame allocations after first use).
    pub fn preset_grade(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        preset: LutPreset,
    ) -> Option<Grade> {
        let slot = preset_slot(preset)?;
        let unpack_3d = self.unpack_3d.as_ref();
        let layout = &self.textures;
        let entry = self.presets[slot].get_or_insert_with(|| {
            if let Some(unpack) = unpack_3d {
                let n = PRESET_LUT_SIZE;
                let bytes = synthesize_preset_volume_3d(preset);
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Built-in 3D LUT preset volume"),
                    size: wgpu::Extent3d {
                        width: n,
                        height: n,
                        depth_or_array_layers: n,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D3,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                queue.write_texture(
                    texture.as_image_copy(),
                    &bytes,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(n * 4),
                        rows_per_image: Some(n),
                    },
                    wgpu::Extent3d {
                        width: n,
                        height: n,
                        depth_or_array_layers: n,
                    },
                );
                let view = texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D3),
                    ..Default::default()
                });
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Built-in 3D LUT preset binding"),
                    layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&unpack.sampler),
                        },
                    ],
                });
                PresetEntry {
                    _texture: texture,
                    group,
                }
            } else {
                let [width, height] = LutSettings::strip_dimensions(PRESET_LUT_SIZE);
                let bytes = synthesize_preset_strip(preset);
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Built-in LUT preset strip"),
                    size: wgpu::Extent3d {
                        width,
                        height,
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
                    texture.as_image_copy(),
                    &bytes,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width * 4),
                        rows_per_image: Some(height),
                    },
                    wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                );
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Built-in LUT preset binding"),
                    layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                    ],
                });
                PresetEntry {
                    _texture: texture,
                    group,
                }
            }
        });
        Some(Grade {
            group: entry.group.clone(),
            settings: [PRESET_LUT_SIZE as f32, 1., 0., 0.],
            overscan: 0,
            pending_unpack: None,
        })
    }

    #[cfg(test)]
    pub fn cached_preset_count(&self) -> usize {
        self.presets.iter().filter(|entry| entry.is_some()).count()
    }

    /// The grade for `lut` reading `strips` (A, then B or A again). The bind group
    /// (and unpacked 3D textures on native/WebGPU) is cached by texture pair and
    /// rebuilt only when either texture is replaced.
    pub fn grade(
        &mut self,
        device: &wgpu::Device,
        lut: &LutSettings,
        strips: [&wgpu::TextureView; 2],
    ) -> Grade {
        let (group, pending_unpack) = match self.groups.iter().find(|entry| {
            entry.src_a == *strips[0] && entry.src_b == *strips[1] && entry.size == lut.size
        }) {
            Some(entry) => (entry.group.clone(), entry.pending_unpack.clone()),
            None => {
                let entry = if let Some(unpack) = &self.unpack_3d {
                    let make_vol = |label| {
                        device.create_texture(&wgpu::TextureDescriptor {
                            label: Some(label),
                            size: wgpu::Extent3d {
                                width: lut.size,
                                height: lut.size,
                                depth_or_array_layers: lut.size,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D3,
                            format: wgpu::TextureFormat::Rgba8Unorm,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING
                                | wgpu::TextureUsages::STORAGE_BINDING,
                            view_formats: &[],
                        })
                    };
                    let vol_a = make_vol("Custom 3D LUT volume A");
                    let view_a = vol_a.create_view(&wgpu::TextureViewDescriptor {
                        dimension: Some(wgpu::TextureViewDimension::D3),
                        ..Default::default()
                    });
                    let unpack_bg_a = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("LUT 2D->3D unpack A"),
                        layout: &unpack.layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(strips[0]),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&view_a),
                            },
                        ],
                    });
                    let same_strip = *strips[0] == *strips[1];
                    let (vol_b, view_b_opt, unpack_bg_b) = if same_strip {
                        (None, None, None)
                    } else {
                        let vol_b = make_vol("Custom 3D LUT volume B");
                        let view_b = vol_b.create_view(&wgpu::TextureViewDescriptor {
                            dimension: Some(wgpu::TextureViewDimension::D3),
                            ..Default::default()
                        });
                        let bg_b = device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("LUT 2D->3D unpack B"),
                            layout: &unpack.layout,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: wgpu::BindingResource::TextureView(strips[1]),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: wgpu::BindingResource::TextureView(&view_b),
                                },
                            ],
                        });
                        (Some(vol_b), Some(view_b), Some(bg_b))
                    };
                    let view_b = view_b_opt.as_ref().unwrap_or(&view_a);
                    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Hardware 3D LUT binding"),
                        layout: &self.textures,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(&view_a),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(view_b),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(&unpack.sampler),
                            },
                        ],
                    });
                    let pending = PendingLut3dUnpack {
                        uploaded: Rc::new(Cell::new(false)),
                        size: lut.size,
                        group_a: unpack_bg_a,
                        group_b: unpack_bg_b,
                    };
                    CachedLutPair {
                        src_a: strips[0].clone(),
                        src_b: strips[1].clone(),
                        size: lut.size,
                        _vol_a: Some(vol_a),
                        _vol_b: vol_b,
                        group,
                        pending_unpack: Some(pending),
                    }
                } else {
                    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("LUT strip binding"),
                        layout: &self.textures,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(strips[0]),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(strips[1]),
                            },
                        ],
                    });
                    CachedLutPair {
                        src_a: strips[0].clone(),
                        src_b: strips[1].clone(),
                        size: lut.size,
                        _vol_a: None,
                        _vol_b: None,
                        group,
                        pending_unpack: None,
                    }
                };
                if self.groups.len() == CACHED_PAIRS {
                    self.groups.remove(0);
                }
                let result = (entry.group.clone(), entry.pending_unpack.clone());
                self.groups.push(entry);
                result
            }
        };
        let (mode, blend) = match (&lut.blend_to, lut.blend_mode) {
            (None, _) => (0., 0.),
            (Some(_), LutBlendMode::Dither) => match dither_steps(lut.blend) {
                0 => (0., 0.),
                steps => (1., steps as f32 / LUT_DITHER_STEPS as f32),
            },
            (Some(_), LutBlendMode::Mix) if lut.blend == 0. => (0., 0.),
            (Some(_), LutBlendMode::Mix) => (2., lut.blend),
        };
        Grade {
            group,
            settings: [
                lut.size as f32,
                if lut.filter == LutFilter::Linear {
                    1.
                } else {
                    0.
                },
                mode,
                blend,
            ],
            overscan: 0,
            pending_unpack,
        }
    }
}

/// Every texture a LUT needs is loaded and exactly `size² × size` pixels. The strips are
/// ordinary texture assets, so this is the dimension check of their admission. Returns
/// the views of LUT A and LUT B (A again when there is no B).
pub(super) fn strips<'a>(
    textures: &'a AssetMap<TextureId, TextureAsset>,
    lut: &LutSettings,
) -> Result<[&'a wgpu::TextureView; 2], String> {
    let [width, height] = LutSettings::strip_dimensions(lut.size);
    let view = |id: &str| -> Result<&'a wgpu::TextureView, String> {
        let asset = textures
            .get(id)
            .ok_or_else(|| format!("LUT texture {id} is not loaded"))?;
        let texture = asset.maps.linear.texture();
        if (texture.width(), texture.height()) != (width, height) {
            return Err(format!(
                "LUT texture {id} is {}x{} pixels; a size {} LUT needs exactly {width}x{height}",
                texture.width(),
                texture.height(),
                lut.size
            ));
        }
        Ok(&asset.maps.linear)
    };
    let first = view(&lut.texture)?;
    let second = lut.blend_to.as_deref().map(view).transpose()?;
    Ok([first, second.unwrap_or(first)])
}

/// The CPU reference of the lookup and of the dither threshold, which `tone.wgsl` is
/// written to match. Only the tests read it: the shader is the implementation.
#[cfg(test)]
mod reference {
    use engine_model::LutFilter;

    /// Strip texel `[x, y]` of the grid point with channel indices `[r, g, b]`.
    pub fn strip_texel(size: u32, [r, g, b]: [u32; 3]) -> [u32; 2] {
        [b * size + r, g]
    }

    /// The grid index `round(byte/255 · (N − 1))`, ties upward (the shader's `floor(x + 0.5)`).
    pub fn nearest_index(size: u32, byte: u8) -> u32 {
        (f32::from(byte) / 255. * (size - 1) as f32 + 0.5).floor() as u32
    }

    /// The strip's colour at grid point `index`, as encoded channel values in 0..1.
    fn grid_colour(strip: &[u8], size: u32, index: [u32; 3]) -> [f32; 3] {
        let [x, y] = strip_texel(size, index);
        let at = ((y * size * size + x) * 4) as usize;
        std::array::from_fn(|channel| f32::from(strip[at + channel]) / 255.)
    }

    /// What the grade pass returns for the sRGB colour `rgb`, as encoded channel values in
    /// 0..1; `strip` is the `N² × N` image as tightly packed RGBA8.
    pub fn lookup(strip: &[u8], size: u32, filter: LutFilter, rgb: [u8; 3]) -> [f32; 3] {
        let top = size - 1;
        match filter {
            LutFilter::Nearest => {
                grid_colour(strip, size, rgb.map(|byte| nearest_index(size, byte)))
            }
            LutFilter::Linear => {
                let position = rgb.map(|byte| f32::from(byte) / 255. * top as f32);
                let low = position.map(|value| (value.floor() as u32).min(top));
                let weight: [f32; 3] =
                    std::array::from_fn(|axis| position[axis] - low[axis] as f32);
                let corner = |bits: [bool; 3]| {
                    grid_colour(
                        strip,
                        size,
                        std::array::from_fn(|axis| (low[axis] + u32::from(bits[axis])).min(top)),
                    )
                };
                let mix = |a: [f32; 3], b: [f32; 3], t: f32| -> [f32; 3] {
                    std::array::from_fn(|channel| a[channel] + (b[channel] - a[channel]) * t)
                };
                let row =
                    |y: bool, z: bool| mix(corner([false, y, z]), corner([true, y, z]), weight[0]);
                let near = mix(row(false, false), row(true, false), weight[1]);
                let far = mix(row(false, true), row(true, true), weight[1]);
                mix(near, far, weight[2])
            }
        }
    }

    /// The 4×4 Bayer value at `(x, y)`: 0 8 2 10 / 12 4 14 6 / 3 11 1 9 / 15 7 13 5.
    /// `tone.wgsl` computes the same bits.
    pub fn bayer(x: u32, y: u32) -> u32 {
        let (y, x) = (y & 3, (x & 3) ^ (y & 3));
        ((x & 1) << 3) | ((y & 1) << 2) | (((x >> 1) & 1) << 1) | (y >> 1)
    }

    /// Whether the pixel at internal coordinates `(x, y)` takes LUT B for `steps` of 16.
    /// The shader compares `(bayer + 0.5)/16 < steps/16`, which is `bayer < steps`.
    pub fn takes_second(x: u32, y: u32, steps: u32) -> bool {
        bayer(x, y) < steps
    }
}

#[cfg(test)]
mod tests {
    use super::reference::*;
    use super::*;

    /// A 2³ strip (4×2 pixels) whose grid point (r, g, b) holds the bytes
    /// `[10 + r·100, 20 + g·100, 30 + b·100]`: every point is recognisable.
    fn cube2() -> Vec<u8> {
        let mut strip = vec![0; 4 * 2 * 4];
        for b in 0..2u32 {
            for g in 0..2u32 {
                for r in 0..2u32 {
                    let [x, y] = strip_texel(2, [r, g, b]);
                    let at = ((y * 4 + x) * 4) as usize;
                    strip[at..at + 4].copy_from_slice(&[
                        (10 + r * 100) as u8,
                        (20 + g * 100) as u8,
                        (30 + b * 100) as u8,
                        255,
                    ]);
                }
            }
        }
        strip
    }

    #[test]
    fn strip_addressing_puts_blue_in_the_block_and_green_in_the_row() {
        assert_eq!(strip_texel(16, [3, 5, 7]), [7 * 16 + 3, 5]);
        assert_eq!(strip_texel(32, [31, 31, 31]), [1023, 31]);
        assert_eq!(strip_texel(2, [1, 0, 1]), [3, 0]);
        assert_eq!(strip_texel(2, [0, 1, 0]), [0, 1]);
    }

    #[test]
    fn nearest_rounds_to_the_grid_and_reads_the_matching_texel() {
        let strip = cube2();
        // Below and above the midpoint of 0..255 for a 2-point axis.
        assert_eq!(nearest_index(2, 127), 0);
        assert_eq!(nearest_index(2, 128), 1);
        assert_eq!((nearest_index(16, 0), nearest_index(16, 255)), (0, 15));
        assert_eq!((nearest_index(32, 8), nearest_index(32, 9)), (1, 1));
        let encoded = |bytes: [u8; 3]| bytes.map(|byte| f32::from(byte) / 255.);
        assert_eq!(
            lookup(&strip, 2, LutFilter::Nearest, [0, 255, 0]),
            encoded([10, 120, 30])
        );
        assert_eq!(
            lookup(&strip, 2, LutFilter::Nearest, [200, 3, 255]),
            encoded([110, 20, 130])
        );
    }

    #[test]
    fn linear_interpolates_trilinearly_between_the_eight_points() {
        let strip = cube2();
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-6);
        let at = |rgb| lookup(&strip, 2, LutFilter::Linear, rgb);
        // The corners are the grid points themselves.
        assert!(close(at([0, 0, 0]), [10. / 255., 20. / 255., 30. / 255.]));
        assert!(close(
            at([255, 255, 255]),
            [110. / 255., 120. / 255., 130. / 255.]
        ));
        // The cube centre averages the eight points, which is 60, 70, 80.
        let centre = at([128, 128, 128]);
        let weight = 128. / 255.;
        let expected = [
            (10. + 100. * weight) / 255.,
            (20. + 100. * weight) / 255.,
            (30. + 100. * weight) / 255.,
        ];
        assert!(close(centre, expected), "{centre:?} vs {expected:?}");
    }

    #[test]
    fn an_identity_strip_returns_every_byte_for_both_filters() {
        for size in [16u32, 32] {
            let mut strip = vec![255; (size * size * size * 4) as usize];
            let value = |index: u32| (f64::from(index) * 255. / f64::from(size - 1)).round() as u8;
            for b in 0..size {
                for g in 0..size {
                    for r in 0..size {
                        let [x, y] = strip_texel(size, [r, g, b]);
                        let at = ((y * size * size + x) * 4) as usize;
                        strip[at..at + 3].copy_from_slice(&[value(r), value(g), value(b)]);
                    }
                }
            }
            for filter in [LutFilter::Nearest, LutFilter::Linear] {
                for byte in 0..=255u8 {
                    let got = lookup(&strip, size, filter, [byte, byte, byte]);
                    let bytes = got.map(|channel| (channel * 255.).round() as u8);
                    // Linear identity is exact; nearest snaps to the grid.
                    if filter == LutFilter::Linear {
                        assert_eq!(bytes, [byte; 3], "size {size} byte {byte}");
                    } else {
                        assert_eq!(bytes[0], value(nearest_index(size, byte)));
                    }
                }
            }
        }
    }

    #[test]
    fn dither_takes_exactly_k_of_16_cells_for_each_quantized_blend() {
        let matrix = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
        for (y, row) in matrix.iter().enumerate() {
            for (x, value) in row.iter().enumerate() {
                assert_eq!(bayer(x as u32, y as u32), *value, "({x}, {y})");
                // The pattern tiles in both directions.
                assert_eq!(bayer(x as u32 + 4, y as u32 + 8), *value);
            }
        }
        for steps in 0..=16u32 {
            let taken = (0..16)
                .filter(|cell| takes_second(cell % 4, cell / 4, steps))
                .count();
            assert_eq!(taken as u32, steps);
            // The shader's float comparison is the same decision.
            for cell in 0..16 {
                let float = (bayer(cell % 4, cell / 4) as f32 + 0.5) / 16. < steps as f32 / 16.;
                assert_eq!(float, takes_second(cell % 4, cell / 4, steps));
            }
            // A flat region of whole patterns has exactly that share.
            let share = (0..64 * 64)
                .filter(|pixel| takes_second(pixel % 64, pixel / 64, steps))
                .count();
            assert_eq!(share as u32 * 16, steps * 64 * 64);
        }
        assert_eq!(dither_steps(0.), 0);
        assert_eq!(dither_steps(0.5), 8);
        assert_eq!(dither_steps(1.), 16);
        assert_eq!(dither_steps(0.03), 0);
        assert_eq!(dither_steps(0.04), 1);
    }

    fn post(edit: impl FnOnce(&mut serde_json::Value)) -> PostProcessSettings {
        let mut value = json!({"tone_mapping": "none"});
        edit(&mut value);
        serde_json::from_value(value).expect("test post settings")
    }
    fn lut(filter: &str, mode: &str) -> serde_json::Value {
        json!({"texture": "a".repeat(64), "size": 16, "filter": filter,
            "blend_to": "b".repeat(64), "blend": 0.5, "blend_mode": mode})
    }

    #[test]
    fn palette_exact_needs_every_input_neutral() {
        use Accumulation::*;
        let exact =
            |post: &PostProcessSettings, accumulation| palette_exact(post, 1., accumulation);
        assert!(exact(&post(|_| {}), Rgba8UnormSrgb));
        assert!(exact(&post(|_| {}), Rgba16Float));
        // The 8-bit linear target cannot hold the dark colours.
        assert!(!exact(&post(|_| {}), Rgba8Unorm));
        // No curve, no scaling, no shifting, no smoothing.
        assert!(!exact(&PostProcessSettings::default(), Rgba8UnormSrgb));
        for edit in [
            json!({"exposure": 1.5}),
            json!({"saturation": 0.9}),
            json!({"contrast": 1.1}),
            json!({"tint": [1, 1, 0.9]}),
            json!({"bloom": {"enabled": true}}),
            json!({"fxaa": true}),
            json!({"vignette": 0.2}),
            json!({"chromatic_aberration": 0.2}),
            json!({"film_grain": 0.2}),
            json!({"crt_scanlines": 0.2}),
            json!({"ssao": {"enabled": true, "intensity": 0.5}}),
            json!({"lut_preset": "cinematic_warm"}),
        ] {
            let changed = post(|v| {
                v.as_object_mut()
                    .unwrap()
                    .extend(edit.as_object().unwrap().clone())
            });
            assert!(!exact(&changed, Rgba16Float), "{edit}");
        }
        assert!(!palette_exact(&post(|_| {}), 1.2, Rgba8UnormSrgb));
        // A grade keeps the palette only when it selects between strips.
        for (filter, mode, expected) in [
            ("nearest", "dither", true),
            ("nearest", "mix", false),
            ("linear", "dither", false),
            ("linear", "mix", false),
        ] {
            let graded = post(|v| v["lut"] = lut(filter, mode));
            assert_eq!(exact(&graded, Rgba8UnormSrgb), expected, "{filter} {mode}");
        }
        let receipt = receipt(
            &post(|v| v["lut"] = lut("nearest", "dither")),
            1.,
            Rgba8UnormSrgb,
        );
        assert_eq!(
            receipt,
            json!({"tone_mapping": "none", "accumulation": "rgba8unorm_srgb", "palette_exact": true,
                "lut_preset": "none",
                "lut": {"size": 16, "filter": "nearest", "blend_mode": "dither", "blend_q": 0.5}})
        );
        assert_eq!(
            super::receipt(&PostProcessSettings::default(), 1., Rgba16Float)["lut"],
            Value::Null
        );
        assert_eq!(
            super::receipt(
                &post(|v| v["lut_preset"] = json!("golden_hour")),
                1.,
                Rgba16Float
            )["lut_preset"],
            json!("golden_hour")
        );
    }

    #[test]
    fn wave43_preset_strip_synthesis_is_deterministic_and_distinct() {
        let presets = [
            LutPreset::CinematicWarm,
            LutPreset::CoolNoir,
            LutPreset::VibrantArcade,
            LutPreset::GoldenHour,
            LutPreset::CrispDaylight,
        ];
        let identity = synthesize_preset_strip(LutPreset::None);
        assert_eq!(identity.len(), 256 * 16 * 4);
        let mut strips = Vec::new();
        for preset in presets {
            let a = synthesize_preset_strip(preset);
            let b = synthesize_preset_strip(preset);
            assert_eq!(a, b, "preset {preset:?} synthesis must be deterministic");
            assert_eq!(a.len(), 256 * 16 * 4);
            assert_ne!(a, identity, "preset {preset:?} must differ from identity");
            // Alpha channel stays 255 across the entire 256x16 strip.
            assert!(a.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
            strips.push((preset, a));
        }
        for i in 0..strips.len() {
            for j in (i + 1)..strips.len() {
                assert_ne!(
                    strips[i].1, strips[j].1,
                    "presets {:?} and {:?} must produce distinct LUT strips",
                    strips[i].0, strips[j].0
                );
            }
        }
    }

    #[test]
    fn wave6_lut_unpack_3d_and_tone_3d_lut_validate_strict_naga_and_match_strip_grid() {
        let unpack_mod = naga::front::wgsl::parse_str(LUT_UNPACK_3D_WGSL).unwrap_or_else(|e| {
            panic!(
                "lut_unpack_3d.wgsl parse failed:\n{}",
                e.emit_to_string(LUT_UNPACK_3D_WGSL)
            )
        });
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&unpack_mod)
        .expect("lut_unpack_3d.wgsl must pass strict WebGPU validation");
        assert_eq!(unpack_mod.entry_points.len(), 1);
        assert_eq!(unpack_mod.entry_points[0].name, "unpack_lut_strip_to_3d");

        let tone_3d = tone_filtered_3d_lut();
        assert!(tone_3d.contains("var lut_a: texture_3d<f32>;"));
        assert!(tone_3d.contains("textureSampleLevel(lut, lut_sampler, uvw, 0.0)"));
        let tone_3d_mod = naga::front::wgsl::parse_str(&tone_3d).unwrap_or_else(|e| {
            panic!(
                "tone_filtered_3d_lut parse failed:\n{}",
                e.emit_to_string(&tone_3d)
            )
        });
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&tone_3d_mod)
        .expect("tone_filtered_3d_lut must pass strict WebGPU validation");

        // Every grid texel (r, g, b) in the 3D volume must match the 2D strip bit-for-bit.
        let n = PRESET_LUT_SIZE;
        let strip = synthesize_preset_strip(LutPreset::CinematicWarm);
        let vol = synthesize_preset_volume_3d(LutPreset::CinematicWarm);
        assert_eq!(vol.len(), (n * n * n * 4) as usize);
        for b in 0..n {
            for g in 0..n {
                for r in 0..n {
                    let [sx, sy] = strip_texel(n, [r, g, b]);
                    let s_at = ((sy * n * n + sx) * 4) as usize;
                    let v_at = (((b * n + g) * n + r) * 4) as usize;
                    assert_eq!(&vol[v_at..v_at + 4], &strip[s_at..s_at + 4]);
                }
            }
        }
    }
}
