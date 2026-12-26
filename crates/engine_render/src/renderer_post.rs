//! Bounded per-view targets and the cache that owns them. All textures belong
//! to presentation; allocation never changes a world. The passes that read the
//! targets live in `renderer_tone.rs` and `renderer_compose.rs`; this module
//! holds what they share (formats, fullscreen pipeline and pass helpers).
//!
//! Targets are keyed by [`AllocationKey`], which contains only the fields that
//! decide what is allocated now or after a resize. Everything else in a
//! `RenderPipeline` (cameras,
//! rectangles, opacity, order, exposure, tint, bloom, FXAA) is read from the
//! active configuration every frame, so editing it allocates nothing.
use super::pixel::FitInputs;
use super::{compose, outline, tone};
use engine_model::{HdrMode, RenderPipeline, ToneMapping, TransparencyMode};
use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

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

/// Every field that decides which textures exist now or after resize. Two
/// configurations with equal keys share one [`Prepared`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AllocationKey {
    pub surface: [u32; 2],
    /// Independent-resolution visible dimensions; pixel-mode fitted target including overscan.
    pub internal: [u32; 2],
    pub target: [u32; 2],
    overscan: u32,
    // Resize identity retains source policy: equal current dimensions can diverge
    // on the next resize (fixed versus scaled), so they cannot share a descriptor.
    resolution_size: Option<[u32; 2]>,
    resolution_scale_bits: u64,
    pub pixel: Option<FitInputs>,
    /// The resolved choice (adapter support applied), not the requested mode.
    pub hdr: bool,
    /// What `hdr`, pixel mode and `tone_mapping` resolve the scene format to.
    pub accumulation: Accumulation,
    /// Resolved hardware MSAA sample count (`1` or `4`, adapter support applied).
    pub msaa_samples: u32,
    pub transparency: TransparencyMode,
    /// Scene requires silhouette IDs and style tables.
    pub outline_targets: bool,
    /// Scene also requires the octahedral normal target of the crease lines.
    pub outline_normals: bool,
    pub custom_effects: bool,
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
        let res = resolved(config, surface);
        Self {
            surface,
            internal: pixel.map_or(res.internal, |p| p.target_size(surface)),
            target: pixel.map_or(res.target, |p| p.target_size(surface)),
            overscan: res.overscan,
            resolution_size: config.resolution.as_ref().and_then(|r| r.size),
            resolution_scale_bits: config
                .resolution
                .as_ref()
                .map_or(1f64, |r| r.scale)
                .to_bits(),
            pixel,
            hdr,
            accumulation: if hdr {
                Accumulation::Rgba16Float
            } else if config.pixel.is_some() && config.post.tone_mapping == ToneMapping::None {
                Accumulation::Rgba8UnormSrgb
            } else {
                Accumulation::Rgba8Unorm
            },
            msaa_samples: config.msaa,
            transparency: config.transparency,
            outline_targets: false,
            outline_normals: false,
            custom_effects: !config.post.effects.is_empty(),
            shadow_map_size,
            views: config
                .views
                .iter()
                .map(|view| (view.id.clone(), view.size))
                .collect(),
        }
    }
    /// Precomputed zero-allocation equivalence check against a [`PreparedQuery`].
    #[inline]
    pub fn matches_query(&self, query: &PreparedQuery<'_>) -> bool {
        self.surface == query.surface
            && self.internal == query.internal
            && self.target == query.target
            && self.overscan == query.overscan
            && self.resolution_size == query.resolution_size
            && self.resolution_scale_bits == query.resolution_scale_bits
            && self.pixel == query.pixel
            && self.hdr == query.hdr
            && self.accumulation == query.accumulation
            && self.msaa_samples == query.msaa_samples
            && self.transparency == query.config.transparency
            && self.outline_targets == query.outline_targets
            && self.outline_normals == query.outline_normals
            && self.custom_effects == query.custom_effects
            && self.shadow_map_size == query.shadow_map_size
            && self.views.len() == query.config.views.len()
            && self
                .views
                .iter()
                .zip(&query.config.views)
                .all(|((id, size), view)| id == &view.id && *size == view.size)
    }
    /// The same allocation after the surface changed size.
    pub fn resized(&self, surface: [u32; 2]) -> Self {
        let internal = self.resolution_size.unwrap_or_else(|| {
            surface.map(|v| {
                (f64::from(v) * f64::from_bits(self.resolution_scale_bits))
                    .round()
                    .max(1.) as u32
            })
        });
        Self {
            surface,
            internal: self.pixel.map_or(internal, |p| p.target_size(surface)),
            target: self.pixel.map_or_else(
                || internal.map(|v| v.saturating_add(self.overscan.saturating_mul(2))),
                |p| p.target_size(surface),
            ),
            ..self.clone()
        }
    }
    /// `TransparencyMode` does not derive `Ord` or `Hash`, and `engine_model` is
    /// not edited here; the exhaustive match keeps both consistent with `Eq`.
    fn order(&self) -> AllocationOrder<'_> {
        let transparency = match self.transparency {
            TransparencyMode::Sorted => 0,
            TransparencyMode::Weighted => 1,
        };
        (
            self.surface,
            self.internal,
            (
                self.target,
                self.overscan,
                self.resolution_size,
                self.resolution_scale_bits,
                self.pixel,
            ),
            self.hdr,
            self.accumulation,
            self.msaa_samples,
            transparency,
            (self.outline_targets, self.outline_normals),
            self.custom_effects,
            self.shadow_map_size,
            &self.views,
        )
    }
}
type AllocationOrder<'a> = (
    [u32; 2],
    [u32; 2],
    ([u32; 2], u32, Option<[u32; 2]>, u64, Option<FitInputs>),
    bool,
    Accumulation,
    u32,
    u8,
    (bool, bool),
    bool,
    u32,
    &'a [(String, [u32; 2])],
);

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
    pub color_msaa: Option<wgpu::TextureView>,
    pub depth_msaa: Option<wgpu::TextureView>,
    pub soft_depth: wgpu::TextureView,
    /// Pre-bound hardware depth view (`target.depth` at 1x, `target.depth_msaa` at 4x)
    /// for the fullscreen 1-triangle `depth_to_soft_depth` blit pass on native/WebGPU.
    pub depth_pack_bind_group: Option<wgpu::BindGroup>,
    pub soft: super::soft_particles::Binding,
    pub oit: Option<super::oit::Targets>,
    pub outline: Option<outline::Targets>,
    pub tone: wgpu::TextureView,
    pub antialiased: wgpu::TextureView,
    /// Bloom, tone and FXAA settings buffer and bind groups for these textures.
    pub post: tone::Bindings,
    pub effects: Option<super::effects::Targets>,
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
/// Zero-allocation reference to either a scene-authored `RenderPipeline` or the
/// renderer's `Rc`-shared manual configuration.
pub(super) enum SelectedConfig<'a> {
    Borrowed(&'a RenderPipeline),
    Shared(Rc<RenderPipeline>),
}
impl SelectedConfig<'_> {
    pub fn into_owned(self) -> RenderPipeline {
        match self {
            Self::Borrowed(config) => config.clone(),
            Self::Shared(config) => (*config).clone(),
        }
    }
    pub fn to_rc(&self) -> Rc<RenderPipeline> {
        match self {
            Self::Borrowed(config) => Rc::new((*config).clone()),
            Self::Shared(config) => Rc::clone(config),
        }
    }
}
impl std::ops::Deref for SelectedConfig<'_> {
    type Target = RenderPipeline;
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed(config) => config,
            Self::Shared(config) => config,
        }
    }
}
impl AsRef<RenderPipeline> for SelectedConfig<'_> {
    fn as_ref(&self) -> &RenderPipeline {
        self
    }
}

/// Stack-only precomputed lookup key for matching a prepared pipeline without
/// recomputing resolution/fit geometry per candidate entry or allocating.
pub(super) struct PreparedQuery<'a> {
    config: &'a RenderPipeline,
    surface: [u32; 2],
    internal: [u32; 2],
    target: [u32; 2],
    overscan: u32,
    resolution_size: Option<[u32; 2]>,
    resolution_scale_bits: u64,
    pixel: Option<FitInputs>,
    hdr: bool,
    accumulation: Accumulation,
    msaa_samples: u32,
    outline_targets: bool,
    outline_normals: bool,
    custom_effects: bool,
    shadow_map_size: u32,
}

impl<'a> PreparedQuery<'a> {
    pub fn new(
        config: &'a RenderPipeline,
        surface: [u32; 2],
        hdr: bool,
        accumulation: Accumulation,
        msaa_samples: u32,
        shadow_map_size: u32,
        outlines: outline::Requirements,
    ) -> Self {
        let pixel = config.pixel.as_ref().map(FitInputs::from);
        let res = resolved(config, surface);
        let internal = pixel.map_or(res.internal, |p| p.target_size(surface));
        let target = pixel.map_or(res.target, |p| p.target_size(surface));
        let resolution_size = config.resolution.as_ref().and_then(|r| r.size);
        let resolution_scale_bits = config
            .resolution
            .as_ref()
            .map_or(1f64, |r| r.scale)
            .to_bits();
        Self {
            config,
            surface,
            internal,
            target,
            overscan: res.overscan,
            resolution_size,
            resolution_scale_bits,
            pixel,
            hdr,
            accumulation,
            msaa_samples,
            outline_targets: outlines.targets,
            outline_normals: outlines.normals,
            custom_effects: !config.post.effects.is_empty(),
            shadow_map_size,
        }
    }
}

pub(super) struct Cache {
    /// The host-selected configuration, shared via `Rc` so frames without an authored
    /// `engine.render_pipeline@1` component never clone `RenderPipeline` per frame.
    pub manual: Rc<RenderPipeline>,
    pub manual_key: AllocationKey,
    pub prepared: Vec<Rc<Prepared>>,
    /// Last matched index in `prepared` for O(1) steady-state frame lookup.
    pub last_prepared_index: usize,
    pub active_key: AllocationKey,
    /// The configuration of the last completed draw, read by capabilities.
    pub active_config: Rc<RenderPipeline>,
    /// Admitted primary mapping, including configuration changes before the next draw.
    pub presentation_config: Rc<RenderPipeline>,
    pub generation: u64,
    pub pending_bytes: u64,
    /// Counted by every `prepare` call, so a test can prove a frame allocated nothing.
    pub allocations: u64,
    pub allocation_bytes: u64,
}
impl Cache {
    /// Fast-path O(1) lookup checking `last_prepared_index` before scanning `prepared`.
    #[inline]
    pub fn find_prepared(&mut self, query: &PreparedQuery<'_>) -> Option<Rc<Prepared>> {
        if let Some(cached) = self.prepared.get(self.last_prepared_index)
            && cached.key.matches_query(query)
        {
            return Some(Rc::clone(cached));
        }
        let index = self
            .prepared
            .iter()
            .position(|value| value.key.matches_query(query))?;
        self.last_prepared_index = index;
        Some(Rc::clone(&self.prepared[index]))
    }

    pub fn commit(&mut self, candidate: Prepared) {
        // Manual preview selection can be accepted before its first draw. A
        // later authored candidate must not evict that fallback if the host
        // cancels its scene admission. Keep active, manual and candidate at
        // most; all retained allocations participate in the staging budget.
        self.prepared.retain(|value| {
            (value.key == self.active_key || value.key == self.manual_key)
                && value.key != candidate.key
        });
        self.last_prepared_index = self.prepared.len();
        self.prepared.push(Rc::new(candidate));
    }
    pub fn note_allocation(&mut self, bytes: u64) {
        self.allocations += 1;
        self.allocation_bytes += bytes;
    }
}
/// Convert full-surface normalized coordinates to primary-image coordinates.
/// Half-open bounds exclude letterbox bars and the far edge consistently with pointer input.
pub(super) fn primary_coordinate(
    surface: [u32; 2],
    viewport: [u32; 4],
    point: [f32; 2],
) -> Option<[f32; 2]> {
    let [x, y, width, height] = viewport;
    let px = point[0] * surface[0] as f32 - x as f32;
    let py = point[1] * surface[1] as f32 - y as f32;
    if !px.is_finite()
        || !py.is_finite()
        || px < 0.
        || py < 0.
        || px >= width as f32
        || py >= height as f32
    {
        return None;
    }
    Some([px / width as f32, py / height as f32])
}

pub(super) fn resolved(
    config: &RenderPipeline,
    surface: [u32; 2],
) -> engine_model::ResolvedResolution {
    match &config.resolution {
        Some(resolution) => resolution.resolve(surface),
        None => engine_model::RenderResolution::default().resolve(surface),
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
/// Returns whether a texture format's feature set supports 4x MSAA rendering and resolve.
#[cfg(test)]
pub(super) fn format_supports_msaa_x4(features: wgpu::TextureFormatFeatures) -> bool {
    features
        .allowed_usages
        .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
        && features.flags.contains(
            wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4
                | wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE,
        )
}

/// Query an adapter directly for 4x MSAA + resolve support on `format`.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) fn adapter_supports_msaa_x4(
    adapter: &wgpu::Adapter,
    format: wgpu::TextureFormat,
) -> bool {
    format_supports_msaa_x4(adapter.get_texture_format_features(format))
}

/// Resolve requested MSAA sample count against adapter capability, gracefully falling back to 1x.
pub(super) fn effective_msaa_samples(requested: u32, msaa_x4_supported: bool) -> u32 {
    if requested == 4 && msaa_x4_supported {
        4
    } else {
        1
    }
}

fn target_bytes([width, height]: [u32; 2], hdr: bool, msaa_samples: u32) -> u64 {
    let pixels = u64::from(width) * u64::from(height);
    let half_pixels = u64::from(width.div_ceil(2)) * u64::from(height.div_ceil(2));
    let color_bpp = if hdr { 8 } else { 4 };
    let msaa_bytes = if msaa_samples > 1 {
        // 4x multisampled scene color + 4x multisampled depth (4 bytes/sample).
        pixels * u64::from(msaa_samples) * (color_bpp + 4)
    } else {
        0
    };
    // Half-res bloom_a/bloom_b plus half-res ssao_a/ssao_b (2 x Rgba8Unorm).
    pixels * (color_bpp + 4 + 4 + 4 + 4) + half_pixels * (if hdr { 16 } else { 8 } + 8) + msaa_bytes
}
/// Byte count and dimension check for an already validated configuration's key.
pub(super) fn validate_allocation(key: &AllocationKey, max_dimension: u32) -> Result<u64, String> {
    if key.pixel.is_none() && key.surface.iter().any(|v| *v == 0 || *v > max_dimension) {
        return Err("Composition surface exceeds the adapter dimension limit".into());
    }
    let dimensions = std::iter::once(key.target).chain(key.views.iter().map(|(_, size)| *size));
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
        bytes += target_bytes(dimensions, key.hdr, key.msaa_samples);
        if key.custom_effects {
            bytes +=
                u64::from(dimensions[0]) * u64::from(dimensions[1]) * if key.hdr { 16 } else { 8 };
            bytes += 16;
        }
        if key.outline_targets {
            let pixels = u64::from(dimensions[0]) * u64::from(dimensions[1]);
            bytes += pixels * outline::ID_BYTES_PER_PIXEL + outline::STYLE_BYTES;
            if key.outline_normals {
                bytes += pixels * outline::NORMAL_BYTES_PER_PIXEL;
            }
        }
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
pub(super) fn compute_post_supported(
    device: &wgpu::Device,
    linear_filtering: bool,
    depth_blit_1x_supported: bool,
) -> bool {
    let limits = device.limits();
    linear_filtering
        && depth_blit_1x_supported
        && limits.max_compute_invocations_per_workgroup >= 256
        && limits.max_compute_workgroup_size_x >= 16
        && limits.max_compute_workgroup_size_y >= 16
        && limits.max_compute_workgroups_per_dimension >= 256
        && limits.max_storage_textures_per_shader_stage >= 1
        && limits.max_texture_dimension_3d >= 256
}

pub(super) fn texture(
    device: &wgpu::Device,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    label: &str,
) -> wgpu::TextureView {
    texture_with_usage(device, size, format, wgpu::TextureUsages::empty(), label)
}

fn texture_with_usage(
    device: &wgpu::Device,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    extra_usage: wgpu::TextureUsages,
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
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | extra_usage
                // Native captures read the internal display image back.
                | if cfg!(target_arch = "wasm32") {
                    wgpu::TextureUsages::empty()
                } else {
                    wgpu::TextureUsages::COPY_SRC
                },
            view_formats: &[],
        })
        .create_view(&Default::default())
}

/// Create a display texture (`Rgba8UnormSrgb` render/sample view) that also exposes an
/// `Rgba8Unorm` `STORAGE_BINDING` view on native/WebGPU for fused compute Tone+LUT+FXAA.
fn display_texture(
    device: &wgpu::Device,
    size: [u32; 2],
    compute_storage: bool,
    label: &str,
) -> (wgpu::TextureView, Option<wgpu::TextureView>) {
    if !compute_storage {
        return (texture(device, size, DISPLAY_FORMAT, label), None);
    }
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | if cfg!(target_arch = "wasm32") {
                wgpu::TextureUsages::empty()
            } else {
                wgpu::TextureUsages::COPY_SRC
            },
        view_formats: &[DISPLAY_FORMAT],
    });
    let srgb_view = tex.create_view(&wgpu::TextureViewDescriptor {
        format: Some(DISPLAY_FORMAT),
        usage: Some(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING),
        ..Default::default()
    });
    let storage_view = tex.create_view(&wgpu::TextureViewDescriptor {
        format: Some(wgpu::TextureFormat::Rgba8Unorm),
        usage: Some(wgpu::TextureUsages::STORAGE_BINDING),
        ..Default::default()
    });
    (srgb_view, Some(storage_view))
}
fn msaa_texture(
    device: &wgpu::Device,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    sample_count: u32,
    extra_usage: wgpu::TextureUsages,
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
            sample_count,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | extra_usage,
            view_formats: &[],
        })
        .create_view(&Default::default())
}
struct TargetSpec {
    size: [u32; 2],
    accumulation: Accumulation,
    msaa_samples: u32,
    weighted: bool,
    outlines: Option<bool>,
    effects: bool,
}
fn target(device: &wgpu::Device, passes: &Passes, spec: TargetSpec) -> Target {
    let TargetSpec {
        size,
        accumulation,
        msaa_samples,
        weighted,
        outlines,
        effects,
    } = spec;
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
    let (color_msaa, depth_msaa) = if msaa_samples == 4 {
        let depth_msaa_extra = if passes
            .depth_pack
            .as_ref()
            .is_some_and(DepthPack::msaa_supported)
        {
            wgpu::TextureUsages::TEXTURE_BINDING
        } else {
            wgpu::TextureUsages::empty()
        };
        (
            Some(msaa_texture(
                device,
                size,
                accumulation.format(),
                4,
                wgpu::TextureUsages::empty(),
                "MSAA 4x linear scene accumulation",
            )),
            Some(msaa_texture(
                device,
                size,
                wgpu::TextureFormat::Depth24Plus,
                4,
                depth_msaa_extra,
                "MSAA 4x view depth",
            )),
        )
    } else {
        (None, None)
    };
    let compute_post = passes.tone.compute_post_supported();
    let storage_flag = if compute_post {
        wgpu::TextureUsages::STORAGE_BINDING
    } else {
        wgpu::TextureUsages::empty()
    };
    let (tone, tone_storage) = display_texture(device, size, compute_post, "Tone mapped view");
    let (antialiased, antialiased_storage) =
        display_texture(device, size, compute_post, "Antialiased view");
    let bloom_a = texture_with_usage(
        device,
        half,
        format,
        storage_flag,
        "Bloom extraction/vertical blur",
    );
    let bloom_b = texture_with_usage(device, half, format, storage_flag, "Bloom horizontal blur");
    let ssao_a = texture_with_usage(
        device,
        half,
        wgpu::TextureFormat::Rgba8Unorm,
        storage_flag,
        "Half-res SSAO raw/vertical bilateral blur",
    );
    let ssao_b = texture(
        device,
        half,
        wgpu::TextureFormat::Rgba8Unorm,
        "Half-res SSAO horizontal bilateral blur",
    );
    let soft_depth = texture(
        device,
        size,
        wgpu::TextureFormat::Rgba8Unorm,
        "Packed opaque soft particle depth",
    );
    let soft = super::soft_particles::Binding::new(
        device,
        &passes.soft_layout,
        &passes.soft_sampler,
        &soft_depth,
    );
    let effects = effects.then(|| {
        super::effects::Targets::new(device, &passes.effects, size, format, &scene, &soft_depth)
    });
    let depth = texture(device, size, wgpu::TextureFormat::Depth24Plus, "View depth");
    let depth_pack_bind_group = passes.depth_pack.as_ref().and_then(|depth_pack| {
        if let Some(depth_msaa) = depth_msaa.as_ref() {
            depth_pack.bind_4x(device, depth_msaa)
        } else {
            Some(depth_pack.bind_1x(device, &depth))
        }
    });
    let post = passes.tone.bind_with_compute(
        device,
        tone::Textures {
            scene: effects.as_ref().map_or(&scene, |t| &t.ping[0]),
            bloom_a: &bloom_a,
            bloom_b: &bloom_b,
            ssao_a: &ssao_a,
            ssao_b: &ssao_b,
            depth: &soft_depth,
            tone: &tone,
            antialiased: &antialiased,
        },
        compute_post.then(|| tone::ComputeTargetInputs {
            size,
            hdr: accumulation == Accumulation::Rgba16Float,
            depth_hw_1x: Some(&depth),
            depth_hw_4x: depth_msaa.as_ref().filter(|_| {
                passes
                    .depth_pack
                    .as_ref()
                    .is_some_and(DepthPack::msaa_supported)
            }),
            tone_storage: tone_storage.as_ref(),
            antialiased_storage: antialiased_storage.as_ref(),
        }),
    );
    Target {
        size,
        oit: weighted.then(|| super::oit::Targets::new(device, &passes.oit_layout, size)),
        depth,
        color_msaa,
        depth_msaa,
        depth_pack_bind_group,
        outline: outlines.map(|normals| passes.outline.target(device, size, &soft_depth, normals)),
        soft,
        post,
        soft_depth,
        effects,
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
    let primary = target(
        device,
        passes,
        TargetSpec {
            size: key.target,
            accumulation: key.accumulation,
            msaa_samples: key.msaa_samples,
            weighted,
            outlines: key.outline_targets.then_some(key.outline_normals),
            effects: key.custom_effects,
        },
    );
    let views: Vec<Target> = key
        .views
        .iter()
        .map(|(_, size)| {
            target(
                device,
                passes,
                TargetSpec {
                    size: *size,
                    accumulation: key.accumulation,
                    msaa_samples: key.msaa_samples,
                    weighted,
                    outlines: key.outline_targets.then_some(key.outline_normals),
                    effects: key.custom_effects,
                },
            )
        })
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

pub(super) const DEPTH_PACK_WGSL: &str = include_str!("depth_pack.wgsl");

/// Fullscreen hardware-depth -> packed 24-bit RGBA8 `soft_depth` blit pass (native & WebGPU).
/// Replaces the redundant full-scene `SoftDepth` geometry rasterization pass while preserving
/// WebGL2 fallback when `DepthPack` is absent.
pub(super) struct DepthPack {
    layout_1x: wgpu::BindGroupLayout,
    pipeline_1x: wgpu::RenderPipeline,
    layout_4x: Option<wgpu::BindGroupLayout>,
    pipeline_4x: Option<wgpu::RenderPipeline>,
    pipeline_4x_resolve: Option<wgpu::RenderPipeline>,
}

impl DepthPack {
    pub(super) fn new(
        device: &wgpu::Device,
        msaa_supported: bool,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Hardware depth to packed soft-depth blit"),
            source: wgpu::ShaderSource::Wgsl(DEPTH_PACK_WGSL.into()),
        });
        let layout_1x = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Depth pack 1x input layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pipeline_layout_1x = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Depth pack 1x pipeline layout"),
            bind_group_layouts: &[Some(&layout_1x)],
            immediate_size: 0,
        });
        let color_target = [Some(wgpu::ColorTargetState {
            format: wgpu::TextureFormat::Rgba8Unorm,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        })];
        let pipeline_1x = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Depth pack 1x blit pipeline"),
            layout: Some(&pipeline_layout_1x),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_depth_pack"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_pack_depth_1x"),
                compilation_options: Default::default(),
                targets: &color_target,
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: pipeline_cache,
        });
        let (layout_4x, pipeline_4x, pipeline_4x_resolve) = if msaa_supported {
            let layout_4x = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Depth pack 4x MSAA input layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: true,
                    },
                    count: None,
                }],
            });
            let pipeline_layout_4x =
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Depth pack 4x MSAA pipeline layout"),
                    bind_group_layouts: &[Some(&layout_4x)],
                    immediate_size: 0,
                });
            let pipeline_4x = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("Depth pack 4x MSAA blit pipeline"),
                layout: Some(&pipeline_layout_4x),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_depth_pack"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_pack_depth_4x"),
                    compilation_options: Default::default(),
                    targets: &color_target,
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: pipeline_cache,
            });
            let pipeline_4x_resolve =
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("Depth pack 4x MSAA blit + 1x depth resolve pipeline"),
                    layout: Some(&pipeline_layout_4x),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_depth_pack"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs_pack_depth_4x_resolve"),
                        compilation_options: Default::default(),
                        targets: &color_target,
                    }),
                    primitive: Default::default(),
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: wgpu::TextureFormat::Depth24Plus,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::Always),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: Default::default(),
                    multiview_mask: None,
                    cache: pipeline_cache,
                });
            (
                Some(layout_4x),
                Some(pipeline_4x),
                Some(pipeline_4x_resolve),
            )
        } else {
            (None, None, None)
        };
        Self {
            layout_1x,
            pipeline_1x,
            layout_4x,
            pipeline_4x,
            pipeline_4x_resolve,
        }
    }

    #[inline]
    pub(super) fn msaa_supported(&self) -> bool {
        self.layout_4x.is_some()
    }

    pub(super) fn bind_1x(
        &self,
        device: &wgpu::Device,
        depth: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Depth pack 1x bind group"),
            layout: &self.layout_1x,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(depth),
            }],
        })
    }

    pub(super) fn bind_4x(
        &self,
        device: &wgpu::Device,
        depth_msaa: &wgpu::TextureView,
    ) -> Option<wgpu::BindGroup> {
        let layout = self.layout_4x.as_ref()?;
        Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Depth pack 4x MSAA bind group"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(depth_msaa),
            }],
        }))
    }

    pub(super) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &Target,
        resolve_depth_1x: bool,
        timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) {
        let bind_group = target
            .depth_pack_bind_group
            .as_ref()
            .expect("depth pack bind group present when depth blit is active");
        let is_msaa = target.depth_msaa.is_some();
        let (pipeline, depth_attachment) = if is_msaa {
            if resolve_depth_1x {
                (
                    self.pipeline_4x_resolve
                        .as_ref()
                        .expect("4x depth resolve pipeline initialized"),
                    Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &target.depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                )
            } else {
                (
                    self.pipeline_4x
                        .as_ref()
                        .expect("4x depth pack pipeline initialized"),
                    None,
                )
            }
        } else {
            (&self.pipeline_1x, None)
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(if is_msaa {
                "Depth-to-soft-depth 4x MSAA blit"
            } else {
                "Depth-to-soft-depth 1x blit"
            }),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.soft_depth,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: depth_attachment,
            timestamp_writes,
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// The post pipelines, created once with the renderer.
pub(super) struct Passes {
    pub effects: wgpu::BindGroupLayout,
    pub soft_layout: wgpu::BindGroupLayout,
    pub soft_sampler: wgpu::Sampler,
    pub oit_layout: wgpu::BindGroupLayout,
    pub tone: tone::Tone,
    pub compose: compose::Compose,
    pub outline: outline::Passes,
    pub depth_pack: Option<DepthPack>,
    /// Opt-in AAA visual environment passes & configuration (all disabled by default).
    pub visual_env: engine_model::VisualEnvironmentConfig,
    pub volumetric_fog: crate::volumetric_fog::VolumetricFogRenderer,
    pub ssr: crate::ssr::SsrRenderer,
    pub water: crate::water::WaterRenderer,
    pub grass: crate::grass::GrassRenderer,
    /// Lazily compiled 4x MSAA scene pipelines (zero startup cost when msaa == 1).
    pub msaa_ldr: Option<Box<super::pipelines::MsaaScenePipelines>>,
    pub msaa_hdr: Option<Box<super::pipelines::MsaaScenePipelines>>,
    pub active_msaa_samples: u32,
    #[cfg(test)]
    pub msaa_x4_override: Option<bool>,
}
impl Passes {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: &wgpu::Device,
        surface: wgpu::TextureFormat,
        hdr_supported: bool,
        hdr_filterable: bool,
        depth_blit_1x_supported: bool,
        depth_blit_4x_supported: bool,
        soft_layout: wgpu::BindGroupLayout,
        oit_layout: wgpu::BindGroupLayout,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let compute_supported =
            compute_post_supported(device, hdr_filterable, depth_blit_1x_supported);
        Self {
            effects: super::effects::layout(device),
            soft_layout,
            soft_sampler: super::soft_particles::sampler(device),
            oit_layout,
            tone: tone::Tone::new_with_compute(
                device,
                surface,
                hdr_supported,
                hdr_filterable,
                compute_supported,
                depth_blit_4x_supported,
                pipeline_cache,
            ),
            compose: compose::Compose::new(device, surface, pipeline_cache),
            outline: outline::Passes::new(device, hdr_supported, pipeline_cache),
            depth_pack: depth_blit_1x_supported
                .then(|| DepthPack::new(device, depth_blit_4x_supported, pipeline_cache)),
            visual_env: engine_model::VisualEnvironmentConfig::default(),
            volumetric_fog: crate::volumetric_fog::VolumetricFogRenderer::new(
                device,
                hdr_supported && hdr_filterable,
                depth_blit_1x_supported,
                pipeline_cache,
            ),
            ssr: crate::ssr::SsrRenderer::new(
                device,
                hdr_supported,
                compute_supported,
                pipeline_cache,
            ),
            water: crate::water::WaterRenderer::new(device, hdr_supported, pipeline_cache),
            grass: crate::grass::GrassRenderer::new(device, hdr_supported, pipeline_cache),
            msaa_ldr: None,
            msaa_hdr: None,
            active_msaa_samples: 1,
            #[cfg(test)]
            msaa_x4_override: None,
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
pub(super) fn texture_layout_filterable(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}
pub(super) fn linear_sampler_layout(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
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
    cache: Option<&wgpu::PipelineCache>,
) -> wgpu::RenderPipeline {
    fullscreen_pipeline_blend(
        device,
        layout,
        shader,
        entry,
        format,
        blend.then_some(wgpu::BlendState::ALPHA_BLENDING),
        cache,
    )
}
pub(super) fn fullscreen_pipeline_blend(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    entry: &str,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    cache: Option<&wgpu::PipelineCache>,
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
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache,
    })
}
#[allow(dead_code)]
pub(super) fn fullscreen_pass(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    binding: &wgpu::BindGroup,
    output: &wgpu::TextureView,
    label: &str,
) {
    fullscreen_pass_groups_with_timestamps(encoder, pipeline, &[binding], output, label, None);
}
pub(super) fn fullscreen_pass_with_timestamps(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    binding: &wgpu::BindGroup,
    output: &wgpu::TextureView,
    label: &str,
    timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
) {
    fullscreen_pass_groups_with_timestamps(
        encoder,
        pipeline,
        &[binding],
        output,
        label,
        timestamp_writes,
    );
}
/// A fullscreen pass with bind groups 0, 1, … in order.
#[allow(dead_code)]
pub(super) fn fullscreen_pass_groups(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    bindings: &[&wgpu::BindGroup],
    output: &wgpu::TextureView,
    label: &str,
) {
    fullscreen_pass_groups_with_timestamps(encoder, pipeline, bindings, output, label, None);
}
pub(super) fn fullscreen_pass_groups_with_timestamps(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    bindings: &[&wgpu::BindGroup],
    output: &wgpu::TextureView,
    label: &str,
    timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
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
        timestamp_writes,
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
            |v: &mut Value| v["post"]["tone_mapping"] = json!("none"),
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
    fn letterbox_input_matches_projection_and_excludes_bars() {
        let config = pipeline(|v| v["resolution"] = json!({"size": [160, 90], "fit": "integer"}));
        let surface = [800, 600];
        let r = resolved(&config, surface);
        assert_eq!(r.viewport, [0, 75, 800, 450]);
        assert_eq!(
            primary_coordinate(surface, r.viewport, [0.5, 0.5]),
            Some([0.5, 0.5])
        );
        assert_eq!(primary_coordinate(surface, r.viewport, [0.5, 0.1]), None);
        assert_eq!(primary_coordinate(surface, r.viewport, [0.5, 0.9]), None);
        assert_eq!(primary_coordinate(surface, r.viewport, [1., 0.5]), None);
        let small = resolved(&config, [80, 60]);
        assert!(small.integer_fallback);
        assert_eq!(
            primary_coordinate([80, 60], small.viewport, [0.5, 0.5]),
            Some([0.5, 23. / 45.])
        );
        // The same camera projection used by drawing is scaled into the viewport,
        // then maps back to its original image coordinate at the input boundary.
        let camera = super::super::camera::Camera {
            perspective: false,
            ..Default::default()
        };
        let value: serde_json::Value =
            serde_json::from_str(&camera.project_points_json(160. / 90., "[[0,0,0]]").unwrap())
                .unwrap();
        let image = [
            value[0][0].as_f64().unwrap() as f32,
            value[0][1].as_f64().unwrap() as f32,
        ];
        let surface_point = [image[0], (75. + image[1] * 450.) / 600.];
        assert_eq!(
            primary_coordinate(surface, r.viewport, surface_point),
            Some(image)
        );
    }

    #[test]
    fn primary_resolution_allocations_preserve_resize_policy() {
        let fixed = pipeline(|v| {
            v["resolution"] = json!({"size": [160, 90], "filter": "nearest", "fit": "integer"})
        });
        let fixed_key = key(&fixed);
        assert_eq!(fixed_key.internal, [160, 90]);
        assert_eq!(fixed_key.resized([800, 600]).internal, [160, 90]);
        let scaled = pipeline(|v| v["resolution"] = json!({"scale": 0.5}));
        let scaled_key = key(&scaled);
        assert_eq!(scaled_key.internal, [160, 120]);
        assert_eq!(scaled_key.resized([801, 601]).internal, [401, 301]);
        assert!(
            validate_allocation(&fixed_key, 2048).unwrap()
                < validate_allocation(&key(&pipeline(|_| {})), 2048).unwrap()
        );
        let changed_sampling = pipeline(
            |v| v["resolution"] = json!({"size": [160, 90], "filter": "linear", "fit": "contain", "backdrop": [0.2, 0.1, 0.3]}),
        );
        assert_eq!(fixed_key, key(&changed_sampling));
    }

    #[test]
    fn outline_budget_is_optional_and_includes_each_view_style_buffer() {
        let mut key = key(&pipeline(|_| {}));
        let baseline = validate_allocation(&key, 2048).unwrap();
        assert!(!key.outline_targets);
        key.outline_targets = true;
        let pixels = u64::from(key.internal[0]) * u64::from(key.internal[1])
            + key
                .views
                .iter()
                .map(|(_, s)| u64::from(s[0]) * u64::from(s[1]))
                .sum::<u64>();
        assert_eq!(
            validate_allocation(&key, 2048).unwrap() - baseline,
            pixels * 4 + (key.views.len() as u64 + 1) * outline::STYLE_BYTES
        );
        assert!(key.resized([160, 120]).outline_targets);
    }

    #[test]
    fn overscan_is_bounded_allocation_identity_while_camera_flags_are_live() {
        let padded = pipeline(|v| v["resolution"] = json!({"size":[64,48],"overscan":1}));
        let padded_key = key(&padded);
        assert_eq!(padded_key.internal, [64, 48]);
        assert_eq!(padded_key.target, [66, 50]);
        assert_eq!(padded_key.resized([800, 600]).target, [66, 50]);
        let compensated = pipeline(|v| {
            v["resolution"] =
                json!({"size":[64,48],"overscan":1,"snap_camera":true,"subpixel_compensation":true})
        });
        assert_eq!(padded_key, key(&compensated));
        assert!(validate_allocation(&padded_key, 64).is_err());
        let plain = key(&pipeline(|v| v["resolution"] = json!({"size":[64,48]})));
        assert!(
            validate_allocation(&padded_key, 2048).unwrap()
                > validate_allocation(&plain, 2048).unwrap()
        );
        let scaled = key(&pipeline(|v| {
            v["resolution"] = json!({"scale":0.5,"overscan":4})
        }));
        assert_eq!(scaled.resized([801, 601]).target, [409, 309]);
        assert!(validate_allocation(&scaled.resized([u32::MAX, u32::MAX]), 2048).is_err());
    }

    #[test]
    fn post_targets_are_bounded_and_live_pass_edits_reuse_two_textures() {
        let base = pipeline(|_| {});
        let mut config = base.clone();
        config.post.effects.push(engine_model::SurfaceDefinition {
            program: "a".repeat(64),
            parameters: Default::default(),
        });
        let one = key(&config);
        let baseline = validate_allocation(&key(&base), 2048).unwrap();
        let pixels = u64::from(one.target[0]) * u64::from(one.target[1])
            + one
                .views
                .iter()
                .map(|(_, s)| u64::from(s[0]) * u64::from(s[1]))
                .sum::<u64>();
        assert_eq!(
            validate_allocation(&one, 2048).unwrap() - baseline,
            pixels * 16 + 16 * (one.views.len() as u64 + 1)
        );
        config.post.effects = vec![config.post.effects[0].clone(); 4];
        config.post.effects[0]
            .parameters
            .insert("offset".into(), json!(0.2));
        assert_eq!(key(&config), one);
        assert!(one.resized([640, 480]).custom_effects);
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

    #[test]
    fn wave17_msaa_allocation_key_budget_and_fallback_helpers() {
        let base_cfg = pipeline(|_| {});
        let msaa_cfg = pipeline(|v| v["msaa"] = json!(4));
        let k1 = key(&base_cfg);
        let k4 = key(&msaa_cfg);
        assert_eq!(k1.msaa_samples, 1);
        assert_eq!(k4.msaa_samples, 4);
        assert_ne!(k1, k4);
        assert_eq!(k4.resized([160, 120]).msaa_samples, 4);

        // HDR 4x MSAA adds 4 * (8 + 4) = 48 bytes per pixel across primary + secondary views.
        let total_pixels = u64::from(k4.target[0]) * u64::from(k4.target[1])
            + k4.views
                .iter()
                .map(|(_, s)| u64::from(s[0]) * u64::from(s[1]))
                .sum::<u64>();
        let b1 = validate_allocation(&k1, 2048).unwrap();
        let b4 = validate_allocation(&k4, 2048).unwrap();
        assert_eq!(b4 - b1, total_pixels * 4 * (8 + 4));

        // LDR 4x MSAA adds 4 * (4 + 4) = 32 bytes per pixel.
        let ldr1 = AllocationKey::new(&base_cfg, [320, 240], false, 2048);
        let ldr4 = AllocationKey::new(&msaa_cfg, [320, 240], false, 2048);
        assert_eq!(
            validate_allocation(&ldr4, 2048).unwrap() - validate_allocation(&ldr1, 2048).unwrap(),
            total_pixels * 4 * (4 + 4)
        );

        // Adapter feature query helper and graceful fallback to 1x.
        assert_eq!(effective_msaa_samples(1, true), 1);
        assert_eq!(effective_msaa_samples(1, false), 1);
        assert_eq!(effective_msaa_samples(4, true), 4);
        assert_eq!(effective_msaa_samples(4, false), 1);

        let supported_features = wgpu::TextureFormatFeatures {
            allowed_usages: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING,
            flags: wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4
                | wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE,
        };
        assert!(format_supports_msaa_x4(supported_features));
        let no_resolve = wgpu::TextureFormatFeatures {
            allowed_usages: wgpu::TextureUsages::RENDER_ATTACHMENT,
            flags: wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4,
        };
        assert!(!format_supports_msaa_x4(no_resolve));
        let no_msaa = wgpu::TextureFormatFeatures {
            allowed_usages: wgpu::TextureUsages::RENDER_ATTACHMENT,
            flags: wgpu::TextureFormatFeatureFlags::empty(),
        };
        assert!(!format_supports_msaa_x4(no_msaa));
    }

    #[test]
    fn depth_pack_wgsl_validates_with_strict_naga_caps() {
        let module =
            naga::front::wgsl::parse_str(DEPTH_PACK_WGSL).expect("depth_pack.wgsl must parse");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("depth_pack.wgsl must pass strict WebGPU validation");
        let names: Vec<&str> = module
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "vs_depth_pack",
                "fs_pack_depth_1x",
                "fs_pack_depth_4x",
                "fs_pack_depth_4x_resolve",
            ]
        );
    }
}
