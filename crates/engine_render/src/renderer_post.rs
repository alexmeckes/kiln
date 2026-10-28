//! Bounded per-view targets and the cache that owns them. All textures belong
//! to presentation; allocation never changes a world. The passes that read the
//! targets live in `renderer_tone.rs` and `renderer_compose.rs`; this module
//! holds what they share (formats, fullscreen pipeline and pass helpers).
//!
//! Targets are keyed by [`AllocationKey`], which contains only the fields that
//! decide what is allocated. Everything else in a `RenderPipeline` (cameras,
//! rectangles, opacity, order, exposure, tint, bloom, FXAA) is read from the
//! active configuration every frame, so editing it allocates nothing.
use super::pixel::FitInputs;
use super::{compose, tone};
use engine_model::{HdrMode, RenderPipeline, ToneMapping, TransparencyMode};
use std::cmp::Ordering;
use std::hash::{Hash, Hasher};

pub(super) const MAX_TARGET_BYTES: u64 = 256 * 1024 * 1024;
pub(super) const DISPLAY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// The format scene colour accumulates in. `Rgba8UnormSrgb` stores encoded values and
/// blends in linear light, so an unlit sRGB palette colour survives the dark end that
/// the 8-bit linear `Rgba8Unorm` target merges; it is used when `hdr` resolves off in
/// pixel mode with `tone_mapping: none`. Every other configuration keeps the format it
/// always had.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Accumulation {
    Rgba8Unorm,
    Rgba8UnormSrgb,
    Rgba16Float,
}
impl Accumulation {
    pub fn format(self) -> wgpu::TextureFormat {
        match self {
            Self::Rgba8Unorm => wgpu::TextureFormat::Rgba8Unorm,
            Self::Rgba8UnormSrgb => wgpu::TextureFormat::Rgba8UnormSrgb,
            Self::Rgba16Float => wgpu::TextureFormat::Rgba16Float,
        }
    }
    /// The name `capabilities_json().tone.accumulation` reports.
    pub fn name(self) -> &'static str {
        match self {
            Self::Rgba8Unorm => "rgba8unorm",
            Self::Rgba8UnormSrgb => "rgba8unorm_srgb",
            Self::Rgba16Float => "rgba16float",
        }
    }
}

/// Every field that decides which textures exist, and nothing else. Two
/// configurations with equal keys share one [`Prepared`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AllocationKey {
    pub surface: [u32; 2],
    /// Size of the primary view target: `surface`, or in pixel mode the fitted
    /// internal image plus overscan.
    pub internal: [u32; 2],
    /// What decides `internal` in pixel mode, kept so a resized surface can refit.
    pub pixel: Option<FitInputs>,
    /// The resolved choice (adapter support applied), not the requested mode.
    pub hdr: bool,
    /// What `hdr`, pixel mode and `tone_mapping` resolve the scene format to.
    pub accumulation: Accumulation,
    pub transparency: TransparencyMode,
    /// False until outline targets exist.
    pub outline_targets: bool,
    pub shadow_map_size: u32,
    /// Each secondary view's id and size, in declaration order.
    pub views: Vec<(String, [u32; 2])>,
}
impl AllocationKey {
    pub fn new(
        config: &RenderPipeline,
        surface: [u32; 2],
        hdr: bool,
        shadow_map_size: u32,
    ) -> Self {
        let pixel = config.pixel.as_ref().map(FitInputs::from);
        Self {
            surface,
            internal: pixel.map_or(surface, |inputs| inputs.target_size(surface)),
            pixel,
            hdr,
            accumulation: if hdr {
                Accumulation::Rgba16Float
            } else if config.pixel.is_some() && config.post.tone_mapping == ToneMapping::None {
                Accumulation::Rgba8UnormSrgb
            } else {
                Accumulation::Rgba8Unorm
            },
            transparency: config.transparency,
            outline_targets: false,
            shadow_map_size,
            views: config
                .views
                .iter()
                .map(|view| (view.id.clone(), view.size))
                .collect(),
        }
    }
    /// The same allocation after the surface changed size.
    pub fn resized(&self, surface: [u32; 2]) -> Self {
        Self {
            surface,
            internal: self
                .pixel
                .map_or(surface, |inputs| inputs.target_size(surface)),
            ..self.clone()
        }
    }
    /// `TransparencyMode` does not derive `Ord` or `Hash`, and `engine_model` is
    /// not edited here; the exhaustive match keeps both consistent with `Eq`.
    #[allow(clippy::type_complexity)]
    fn order(
        &self,
    ) -> (
        [u32; 2],
        [u32; 2],
        Option<FitInputs>,
        bool,
        Accumulation,
        u8,
        bool,
        u32,
        &[(String, [u32; 2])],
    ) {
        let transparency = match self.transparency {
            TransparencyMode::Sorted => 0,
            TransparencyMode::Weighted => 1,
        };
        (
            self.surface,
            self.internal,
            self.pixel,
            self.hdr,
            self.accumulation,
            transparency,
            self.outline_targets,
            self.shadow_map_size,
            &self.views,
        )
    }
}
impl Ord for AllocationKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.order().cmp(&other.order())
    }
}
impl PartialOrd for AllocationKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Hash for AllocationKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.order().hash(state);
    }
}

#[derive(Clone)]
pub(super) struct Target {
    pub size: [u32; 2],
    pub scene: wgpu::TextureView,
    pub depth: wgpu::TextureView,
    pub soft_depth: wgpu::TextureView,
    pub oit: Option<super::oit::Targets>,
    pub tone: wgpu::TextureView,
    pub antialiased: wgpu::TextureView,
    /// Bloom, tone and FXAA settings buffer and bind groups for these textures.
    pub post: tone::Bindings,
}
impl Target {
    pub fn output(&self, fxaa: bool) -> &wgpu::TextureView {
        if fxaa { &self.antialiased } else { &self.tone }
    }
}
#[derive(Clone)]
pub(super) struct Prepared {
    pub key: AllocationKey,
    pub bytes: u64,
    pub primary: Target,
    pub views: Vec<Target>,
    pub compose: compose::Bindings,
}
pub(super) struct Cache {
    /// The host-selected configuration, used while no scene entity authors one.
    pub manual: RenderPipeline,
    pub manual_key: AllocationKey,
    pub prepared: Vec<Prepared>,
    pub active_key: AllocationKey,
    /// The configuration of the last completed draw, read by capabilities.
    pub active_config: RenderPipeline,
    pub generation: u64,
    pub pending_bytes: u64,
    /// Counted by every `prepare` call, so a test can prove a frame allocated nothing.
    pub allocations: u64,
    pub allocation_bytes: u64,
}
impl Cache {
    pub fn commit(&mut self, candidate: Prepared) {
        // Manual preview selection can be accepted before its first draw. A
        // later authored candidate must not evict that fallback if the host
        // cancels its scene admission. Keep active, manual and candidate at
        // most; all retained allocations participate in the staging budget.
        self.prepared.retain(|value| {
            (value.key == self.active_key || value.key == self.manual_key)
                && value.key != candidate.key
        });
        self.prepared.push(candidate);
    }
    pub fn note_allocation(&mut self, bytes: u64) {
        self.allocations += 1;
        self.allocation_bytes += bytes;
    }
}
pub(super) fn hdr_enabled(config: &RenderPipeline, supported: bool) -> Result<bool, String> {
    if config.transparency == TransparencyMode::Weighted && !supported {
        return Err("Weighted transparency requires RGBA16Float rendering/blending; no silent sorting fallback".into());
    }
    match config.hdr {
        HdrMode::Required if !supported => Err(
            "This adapter cannot blend/render RGBA16Float; required HDR was not admitted".into(),
        ),
        HdrMode::Off => Ok(false),
        _ => Ok(supported),
    }
}
fn target_bytes([width, height]: [u32; 2], hdr: bool) -> u64 {
    let pixels = u64::from(width) * u64::from(height);
    let bloom_pixels = u64::from(width.div_ceil(2)) * u64::from(height.div_ceil(2));
    pixels * (if hdr { 8 } else { 4 } + 4 + 4 + 4 + 4) + bloom_pixels * if hdr { 16 } else { 8 }
}
/// Byte count and dimension check for an already validated configuration's key.
pub(super) fn validate_allocation(key: &AllocationKey, max_dimension: u32) -> Result<u64, String> {
    let dimensions = std::iter::once(key.internal).chain(key.views.iter().map(|(_, size)| *size));
    // Composition blends decoded linear values in an sRGB target before final
    // encoding. Pixel mode writes the surface directly and allocates no such target.
    let mut bytes = if key.pixel.is_some() {
        0
    } else {
        u64::from(key.surface[0]) * u64::from(key.surface[1]) * 4
    };
    for dimensions in dimensions {
        if dimensions.iter().any(|v| *v == 0 || *v > max_dimension) {
            return Err("Render target exceeds the adapter's dimension limit".into());
        }
        bytes += target_bytes(dimensions, key.hdr);
        if key.transparency == TransparencyMode::Weighted {
            bytes += u64::from(dimensions[0]) * u64::from(dimensions[1]) * 12;
        }
    }
    if bytes > MAX_TARGET_BYTES {
        return Err(format!(
            "Render targets need {bytes} bytes; active configuration limit is {MAX_TARGET_BYTES}"
        ));
    }
    Ok(bytes)
}
pub(super) fn texture(
    device: &wgpu::Device,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    label: &str,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}
fn target(
    device: &wgpu::Device,
    passes: &Passes,
    size: [u32; 2],
    accumulation: Accumulation,
    weighted: bool,
) -> Target {
    // Bloom needs float targets, so only the scene follows the accumulation format.
    let format = if accumulation == Accumulation::Rgba16Float {
        wgpu::TextureFormat::Rgba16Float
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    };
    let half = size.map(|v| v.div_ceil(2));
    let scene = texture(
        device,
        size,
        accumulation.format(),
        "Linear scene accumulation",
    );
    let tone = texture(device, size, DISPLAY_FORMAT, "Tone mapped view");
    let antialiased = texture(device, size, DISPLAY_FORMAT, "Antialiased view");
    let bloom_a = texture(device, half, format, "Bloom extraction/vertical blur");
    let bloom_b = texture(device, half, format, "Bloom horizontal blur");
    Target {
        size,
        oit: weighted.then(|| super::oit::Targets::new(device, size)),
        depth: texture(device, size, wgpu::TextureFormat::Depth24Plus, "View depth"),
        soft_depth: texture(
            device,
            size,
            wgpu::TextureFormat::Rgba8Unorm,
            "Packed opaque soft particle depth",
        ),
        post: passes.tone.bind(
            device,
            tone::Textures {
                scene: &scene,
                bloom_a: &bloom_a,
                bloom_b: &bloom_b,
                tone: &tone,
                antialiased: &antialiased,
            },
        ),
        scene,
        tone,
        antialiased,
    }
}
/// Allocate every texture, uniform buffer and bind group for `key`. The caller
/// validated the configuration the key came from and counts the allocation.
pub(super) fn prepare(
    device: &wgpu::Device,
    passes: &Passes,
    key: AllocationKey,
    max_dimension: u32,
) -> Result<Prepared, String> {
    let bytes = validate_allocation(&key, max_dimension)?;
    let weighted = key.transparency == TransparencyMode::Weighted;
    let primary = target(device, passes, key.internal, key.accumulation, weighted);
    let views: Vec<Target> = key
        .views
        .iter()
        .map(|(_, size)| target(device, passes, *size, key.accumulation, weighted))
        .collect();
    let sources: Vec<_> = std::iter::once(&primary)
        .chain(&views)
        .map(|target| (&target.tone, &target.antialiased))
        .collect();
    Ok(Prepared {
        compose: passes
            .compose
            .bind(device, key.surface, &sources, key.pixel.is_none()),
        key,
        bytes,
        primary,
        views,
    })
}

/// The post pipelines, created once with the renderer.
pub(super) struct Passes {
    pub tone: tone::Tone,
    pub compose: compose::Compose,
}
impl Passes {
    pub fn new(device: &wgpu::Device, surface: wgpu::TextureFormat, hdr_supported: bool) -> Self {
        Self {
            tone: tone::Tone::new(device, hdr_supported),
            compose: compose::Compose::new(device, surface),
        }
    }
}

pub(super) fn texture_layout(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}
pub(super) fn uniform_layout(binding: u32, bytes: usize) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(bytes as u64),
        },
        count: None,
    }
}
/// A uniform buffer that stays alive with its bind groups; passes rewrite it
/// with `queue.write_buffer` every frame.
pub(super) fn settings_buffer(device: &wgpu::Device, bytes: usize, label: &str) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: bytes as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
pub(super) fn fullscreen_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    entry: &str,
    format: wgpu::TextureFormat,
    blend: bool,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(entry),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("fullscreen_vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: blend.then_some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}
pub(super) fn fullscreen_pass(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    binding: &wgpu::BindGroup,
    output: &wgpu::TextureView,
    label: &str,
) {
    fullscreen_pass_groups(encoder, pipeline, &[binding], output, label);
}
/// A fullscreen pass with bind groups 0, 1, … in order.
pub(super) fn fullscreen_pass_groups(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    bindings: &[&wgpu::BindGroup],
    output: &wgpu::TextureView,
    label: &str,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: output,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    for (index, binding) in bindings.iter().enumerate() {
        pass.set_bind_group(index as u32, *binding, &[]);
    }
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::collections::BTreeSet;

    fn pipeline(edit: impl FnOnce(&mut Value)) -> RenderPipeline {
        let mut value = json!({
            "post": {"exposure": 1.0, "tint": [1, 1, 1], "fxaa": false},
            "views": [
                {"id": "mirror", "size": [128, 64], "rect": [0, 0, 0.5, 0.5], "order": 1, "opacity": 1.0,
                 "camera": {"projection": "orthographic", "target": [0, 0, 0], "yaw": 0, "pitch": 0, "distance": 8, "ortho_height": 2}},
                {"id": "map", "size": [64, 64], "rect": [0.5, 0.5, 0.5, 0.5], "order": 2, "opacity": 1.0}
            ]
        });
        edit(&mut value);
        RenderPipeline::parse_value(value).expect("test configuration is valid")
    }
    fn key(config: &RenderPipeline) -> AllocationKey {
        AllocationKey::new(config, [320, 240], true, 2048)
    }

    #[test]
    fn allocation_key_ignores_every_live_field() {
        let base = key(&pipeline(|_| {}));
        for edit in [
            |v: &mut Value| v["views"][0]["camera"]["yaw"] = json!(1.2),
            |v: &mut Value| v["views"][0]["camera"]["ortho_height"] = json!(5),
            |v: &mut Value| v["views"][1]["rect"] = json!([0.1, 0.2, 0.3, 0.4]),
            |v: &mut Value| v["views"][1]["opacity"] = json!(0.25),
            |v: &mut Value| v["views"][1]["order"] = json!(-3),
            |v: &mut Value| v["post"]["exposure"] = json!(2.5),
            |v: &mut Value| v["post"]["tint"] = json!([0.5, 1, 1.5]),
            |v: &mut Value| v["post"]["saturation"] = json!(0.5),
            |v: &mut Value| v["post"]["contrast"] = json!(1.5),
            |v: &mut Value| v["post"]["bloom"] = json!({"enabled": true, "strength": 0.4}),
            |v: &mut Value| v["post"]["fxaa"] = json!(true),
        ] {
            assert_eq!(base, key(&pipeline(edit)));
        }
    }

    #[test]
    fn allocation_key_changes_with_every_allocation_field() {
        let config = pipeline(|_| {});
        let base = key(&config);
        let others = [
            AllocationKey::new(&config, [321, 240], true, 2048),
            AllocationKey::new(&config, [320, 240], false, 2048),
            AllocationKey::new(&config, [320, 240], true, 1024),
            key(&pipeline(|v| v["views"][0]["size"] = json!([128, 65]))),
            key(&pipeline(|v| v["views"][0]["id"] = json!("renamed"))),
            key(&pipeline(|v| {
                v["views"].as_array_mut().unwrap().pop();
            })),
            key(&pipeline(|v| v["transparency"] = json!("weighted"))),
        ];
        let distinct: BTreeSet<_> = others.iter().chain([&base]).collect();
        assert_eq!(distinct.len(), others.len() + 1);
        assert_eq!(base.resized([160, 120]).surface, [160, 120]);
        assert_eq!(base.resized([160, 120]).internal, [160, 120]);
        assert_eq!(base.resized([320, 240]), base);
    }

    #[test]
    fn accumulation_is_srgb_only_in_pixel_mode_with_tone_none_and_hdr_off() {
        let pixel = json!({"pixel_world_size": 0.0260417, "min_internal": [240, 480],
            "max_internal": [420, 760]});
        let accumulation = |hdr: bool, with_pixel: bool, tone: &str| {
            let config = pipeline(|v| {
                v["post"]["tone_mapping"] = json!(tone);
                if with_pixel {
                    v["pixel"] = pixel.clone();
                    v["views"] = json!([]);
                }
            });
            AllocationKey::new(&config, [1080, 1920], hdr, 2048).accumulation
        };
        use Accumulation::*;
        assert_eq!(accumulation(false, true, "none"), Rgba8UnormSrgb);
        // Every other configuration keeps the format it always had.
        assert_eq!(accumulation(false, true, "aces"), Rgba8Unorm);
        assert_eq!(accumulation(false, false, "none"), Rgba8Unorm);
        assert_eq!(accumulation(false, false, "aces"), Rgba8Unorm);
        assert_eq!(accumulation(true, true, "none"), Rgba16Float);
        assert_eq!(accumulation(true, false, "aces"), Rgba16Float);
        assert_eq!(Rgba8UnormSrgb.format(), wgpu::TextureFormat::Rgba8UnormSrgb);
        assert_eq!(Rgba16Float.name(), "rgba16float");
        // The grade is a live field: neither its strips nor its blend allocate.
        let graded = |edit: fn(&mut Value)| {
            let config = pipeline(|v| {
                v["post"]["tone_mapping"] = json!("none");
                v["pixel"] = pixel.clone();
                v["views"] = json!([]);
                edit(v);
            });
            AllocationKey::new(&config, [1080, 1920], false, 2048)
        };
        let plain = graded(|_| {});
        for edit in [
            (|v: &mut Value| v["post"]["lut"] = json!({"texture": "a".repeat(64), "size": 16}))
                as fn(&mut Value),
            |v: &mut Value| {
                v["post"]["lut"] = json!({"texture": "c".repeat(64), "size": 32,
                    "blend_to": "d".repeat(64), "blend": 0.75, "blend_mode": "mix",
                    "filter": "linear"})
            },
        ] {
            assert_eq!(plain, graded(edit));
        }
    }

    #[test]
    fn allocation_bytes_follow_the_key() {
        let config = pipeline(|_| {});
        let bytes = validate_allocation(&key(&config), 2048).unwrap();
        let smaller = key(&pipeline(|v| {
            v["views"].as_array_mut().unwrap().pop();
        }));
        assert!(validate_allocation(&smaller, 2048).unwrap() < bytes);
        assert!(validate_allocation(&key(&config), 100).is_err());
    }
}
