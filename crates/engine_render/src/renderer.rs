//! Shared native/WebGPU/WebGL2 scene presentation, independent of game rules.
use crate::{Admission, RenderError, error, ibl, platform};
use bytemuck::{Pod, Zeroable};
use engine_core::RenderEntity;
use glam::{Mat4, Vec2, Vec3};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::{Arc, Mutex},
};
use wgpu::util::DeviceExt;
#[path = "renderer_camera.rs"]
mod camera;
#[path = "renderer_camera_snap.rs"]
mod camera_snap;
#[cfg(not(target_arch = "wasm32"))]
#[path = "renderer_capture.rs"]
mod capture;
#[path = "renderer_decal_receivers.rs"]
mod decal_receivers;
#[path = "renderer_decals.rs"]
mod decals;
#[cfg(not(target_arch = "wasm32"))]
pub use capture::{CapturedFrame, MAX_CAPTURE_PIXELS, MAX_CAPTURE_SIDE};
#[cfg(not(target_arch = "wasm32"))]
pub use outline::OutlinePrepass;
#[path = "renderer_bursts.rs"]
mod bursts;
#[path = "renderer_bvh.rs"]
mod bvh;
#[path = "renderer_compose.rs"]
mod compose;
#[path = "renderer_debug.rs"]
mod debug;
#[path = "renderer_effect_programs.rs"]
mod effect_programs;
#[path = "renderer_effects.rs"]
mod effects;
#[path = "renderer_gltf.rs"]
mod glb;
#[path = "renderer_gpu_bounds.rs"]
mod gpu_bounds;
#[path = "renderer_gpu_cull.rs"]
mod gpu_cull;
#[path = "renderer_gpu_particles.rs"]
mod gpu_particles;
#[path = "renderer_gpu_particles_shader.rs"]
mod gpu_particles_shader;
#[path = "hi_z.rs"]
mod hi_z;
#[path = "renderer_instance_sets.rs"]
mod instance_sets;
#[path = "renderer_interner.rs"]
mod interner;
#[path = "z_prepass.rs"]
mod z_prepass;
use interner::{
    AssetMap, CurvedKind, FastMap, FastSet, MeshId, ProceduralId, ProgramId, TerrainId, TextureId,
    ViewTextureId,
};
#[path = "renderer_lighting.rs"]
mod lighting;
#[path = "renderer_lighting2d.rs"]
mod lighting2d;
#[path = "renderer_local_shadows.rs"]
mod local_shadows;
#[path = "renderer_lut.rs"]
mod lut;
#[path = "renderer_material.rs"]
mod material;
#[path = "renderer_material_cache.rs"]
mod material_cache;
#[path = "renderer_material_gpu.rs"]
mod material_gpu;
#[path = "renderer_moldpack/mod.rs"]
mod moldpack;
pub use moldpack::{
    BoneLocalTransform, BoneSocketAttachment, ClipBlendLayer, EvaluatedPose,
    MOLD_Z_UP_TO_KILN_Y_UP, MoldPackAnimBlender, MoldPackBatchCache, MoldPackBoneSockets,
    MoldPackImportedLod, MoldPackLiveActor, MoldPackLiveZone, MoldPackLodSelector, MoldPackLodSet,
    MoldPackPoseEvaluator, MoldPackReloadReport, MoldPackWindParams, MoldPackZoneInstance,
    ResolvedSocketTransform, build_moldpack_character_entities, moldpack_skinned_render_entity,
    moldpack_socket_render_entities,
};
#[cfg(not(target_arch = "wasm32"))]
pub use moldpack::{
    MoldPackCaptureConfig, MoldPackFrameDelta, MoldPackVisualCapture, compare_moldpack_captures,
};
#[path = "renderer_morph.rs"]
mod morph;
#[path = "renderer_oit.rs"]
mod oit;
#[path = "renderer_outline.rs"]
mod outline;
#[path = "renderer_particles.rs"]
mod particles;
#[path = "renderer_pixel.rs"]
mod pixel;
#[path = "renderer_pixel_sprites.rs"]
mod pixel_sprites;
#[path = "renderer_post.rs"]
mod post;
#[path = "renderer_presentation_clock.rs"]
mod presentation_clock;
#[path = "renderer_primitives.rs"]
mod primitives;
#[path = "renderer_procedural.rs"]
mod procedural;
#[path = "renderer_program_gpu.rs"]
mod program_gpu;
#[path = "renderer_program_shader.rs"]
mod program_shader;
#[path = "renderer_render_bundle.rs"]
mod render_bundle;
#[path = "renderer_soft_particles.rs"]
mod soft_particles;
#[path = "renderer_stability.rs"]
mod stability;
#[path = "renderer_status.rs"]
mod status;
#[path = "renderer_toon.rs"]
mod toon;
pub use status::RenderStatus;

/// Content-addressed GPU asset reference sets exchanged between native hosts
/// and `SceneRenderer` without JSON round-tripping.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderAssetRefs {
    #[serde(default)]
    pub instance_tables: BTreeSet<String>,
    pub meshes: BTreeSet<String>,
    #[serde(default)]
    pub programs: BTreeSet<String>,
    pub textures: BTreeSet<String>,
}
#[path = "renderer_diagnostics.rs"]
mod diagnostics;
#[path = "renderer_empty_vec.rs"]
mod empty_vec;
#[path = "renderer_particle_scratch.rs"]
mod particle_scratch;
#[path = "renderer_selection.rs"]
mod selection;
#[path = "renderer_sprites.rs"]
mod sprites;
#[path = "renderer_sprites_gpu.rs"]
mod sprites_gpu;
#[path = "renderer_staging.rs"]
mod staging;
#[path = "renderer_texture.rs"]
mod texture;
#[path = "renderer_texture_gpu.rs"]
mod texture_gpu;
#[path = "renderer_tone.rs"]
mod tone;
#[path = "renderer_trails.rs"]
mod trails;
#[path = "renderer_trails_gpu.rs"]
mod trails_gpu;
use camera::Camera;
#[path = "renderer_environment.rs"]
mod environment;
#[path = "renderer_terrain.rs"]
mod terrain;
#[path = "renderer_transform.rs"]
mod transform;
use transform::entity_matrix;
#[path = "renderer_skin.rs"]
pub(crate) mod skin;
#[path = "renderer_skin_pool.rs"]
mod skin_pool;
#[path = "renderer_sky.rs"]
mod sky;
#[cfg(not(target_arch = "wasm32"))]
#[path = "renderer_ui_overlay.rs"]
mod ui_overlay;

#[path = "renderer_assets.rs"]
mod assets_ops;
#[path = "renderer_camera_pick.rs"]
mod camera_pick;
use camera_pick::{corners, line, ray_bounds};
#[path = "renderer_pipelines.rs"]
mod pipelines;
#[cfg(not(target_arch = "wasm32"))]
use pipelines::overlay_signature;
use pipelines::{
    GeometryPass, diagnostics_error, geometry_pipeline, geometry_pipeline_kind,
    geometry_pipeline_mode, instance_buffer, line_pipeline, mesh, missing_asset_error,
    missing_uv_error, sha256_matches_hex, shadow_clear_pipeline, shadow_depth_only_pipeline,
    texture_not_loaded_error, texture_view, unsupported_srgb_accumulation_error,
};
#[path = "renderer_scene_init.rs"]
mod scene_init;
use scene_init::SceneBuilder;
#[path = "renderer_capabilities.rs"]
mod capabilities;
#[path = "renderer_config.rs"]
mod config;
#[path = "renderer_containers.rs"]
mod containers;
pub(crate) use containers::Vertex;
use containers::*;
#[path = "renderer_frame.rs"]
mod frame;
#[path = "renderer_mesh_lod.rs"]
mod mesh_lod;
#[path = "retained_scene.rs"]
pub(crate) mod retained_scene;
#[path = "renderer_ui_views.rs"]
mod ui_views;
#[path = "renderer_view_pass/mod.rs"]
mod view_pass;
/// CPU-only decoded data. Hosts may create these on background workers; GPU
/// upload and cache publication remain on the renderer's owning thread.
pub struct PreparedMesh {
    bounds: Vec<(Vec3, Vec3)>,
    source_bytes: usize,
    parsed: glb::ImportedAsset,
}
impl PreparedMesh {
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > engine_assets::MAX_GLB_BYTES {
            return Err("Mesh source exceeds limit".into());
        }
        let parsed = glb::parse(bytes)?;
        Self::from_imported(parsed, bytes.len())
    }

    pub fn from_moldpack_asset(
        asset: &engine_assets::moldpack::PackAsset,
        lod_index: usize,
        compressed_textures: &[engine_assets::moldpack::PackCompressedTexture],
        bc_textures_supported: bool,
    ) -> Result<Self, String> {
        Self::from_moldpack_asset_with_features(
            asset,
            lod_index,
            compressed_textures,
            bc_textures_supported,
            false,
        )
    }

    pub fn from_moldpack_asset_with_features(
        asset: &engine_assets::moldpack::PackAsset,
        lod_index: usize,
        compressed_textures: &[engine_assets::moldpack::PackCompressedTexture],
        bc_textures_supported: bool,
        etc2_textures_supported: bool,
    ) -> Result<Self, String> {
        let parsed = moldpack::convert_pack_asset(
            asset,
            lod_index,
            compressed_textures,
            bc_textures_supported,
            etc2_textures_supported,
        )?;
        let source_bytes = parsed
            .primitives
            .iter()
            .map(|p| p.vertices.len() * std::mem::size_of::<Vertex>() + p.indices.len() * 4)
            .sum::<usize>()
            + parsed
                .images
                .values()
                .map(texture::Image::bytes)
                .sum::<usize>()
            + parsed
                .compressed_images
                .values()
                .map(engine_assets::moldpack::Ktx2Texture::gpu_bytes)
                .sum::<usize>();
        Self::from_imported(parsed, source_bytes)
    }

    fn from_imported(parsed: glb::ImportedAsset, source_bytes: usize) -> Result<Self, String> {
        let bounds = parsed
            .primitives
            .iter()
            .map(|p| skin::bounds(p.vertices.iter().map(|v| Vec3::from_array(v.position))).unwrap())
            .collect();
        Ok(Self {
            source_bytes,
            parsed,
            bounds,
        })
    }
}
pub struct PreparedTexture {
    texture: texture::DecodedTexture,
    /// Lazily decoded mip-0 RGBA8 cache for compressed KTX2 textures when `.rgba()` is requested.
    /// Uncompressed `DecodedTexture::Rgba` borrows `levels[0].rgba` directly without cloning.
    base_rgba_cache: std::sync::OnceLock<Vec<u8>>,
    environment: environment::ImageLighting,
    prefiltered_ldr_mips: Option<Vec<(u32, u32, Vec<u8>)>>,
}
impl PreparedTexture {
    /// Borrow the decoded sRGB base level for bounded host-side UI painting.
    /// Hosts retaining a copy must account for it in their resource reservation.
    /// For compressed KTX2 textures, mip 0 is CPU-decompressed lazily on first call.
    pub fn rgba(&self) -> (u32, u32, &[u8]) {
        let (width, height) = self.texture.dimensions();
        let bytes = match &self.texture {
            texture::DecodedTexture::Rgba(image) => image.levels[0].rgba.as_slice(),
            texture::DecodedTexture::Compressed(ktx2) => self
                .base_rgba_cache
                .get_or_init(|| {
                    engine_assets::moldpack::decode_ktx2_mip_to_rgba8(ktx2.format, &ktx2.levels[0])
                        .unwrap_or_default()
                })
                .as_slice(),
        };
        (width, height, bytes)
    }

    #[cfg(test)]
    pub(crate) fn has_cached_base_rgba(&self) -> bool {
        self.base_rgba_cache.get().is_some()
    }

    /// Returns `true` when this prepared texture carries block-compressed KTX2 mip payloads.
    pub fn is_compressed(&self) -> bool {
        self.texture.is_compressed()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        Self::from_decoded(texture::DecodedTexture::decode_any(bytes)?)
    }

    /// Decode only mip level 0 on the CPU, deferring mipmap pyramid generation (`1..mip_count`)
    /// to [`crate::GpuMipmapGenerator`] on the GPU during upload.
    pub fn decode_base_only(bytes: &[u8]) -> Result<Self, String> {
        Self::from_decoded(texture::DecodedTexture::decode_any_base_only(bytes)?)
    }

    fn from_decoded(decoded: texture::DecodedTexture) -> Result<Self, String> {
        let base_rgba_cache = std::sync::OnceLock::new();
        let (width, height) = decoded.dimensions();
        let (environment, prefiltered_ldr_mips) = match &decoded {
            texture::DecodedTexture::Rgba(image) => {
                let env = environment::analyze(image);
                let prefiltered = if env.equirectangular {
                    Some(
                        ibl::prefilter_ggx_equirect_rgba8(width, height, &image.levels[0].rgba)?
                            .to_srgb_rgba8_mips(),
                    )
                } else {
                    None
                };
                (env, prefiltered)
            }
            texture::DecodedTexture::Compressed(ktx2) => {
                let equirectangular = ktx2.width == ktx2.height * 2 && ktx2.height >= 2;
                let max_mip = (ktx2.levels.len().saturating_sub(1)) as f32;
                if equirectangular {
                    let base_rgba = engine_assets::moldpack::decode_ktx2_mip_to_rgba8(
                        ktx2.format,
                        &ktx2.levels[0],
                    )?;
                    let prefiltered = ibl::prefilter_ggx_equirect_rgba8(width, height, &base_rgba)?
                        .to_srgb_rgba8_mips();
                    let mip0 = texture::Image {
                        levels: vec![texture::Mip {
                            width: ktx2.width,
                            height: ktx2.height,
                            rgba: base_rgba,
                        }],
                        has_alpha: decoded.has_alpha(),
                        mip_count: 1,
                    };
                    let mut env = environment::analyze(&mip0);
                    env.max_mip = max_mip;
                    let _ = base_rgba_cache.set(mip0.levels.into_iter().next().unwrap().rgba);
                    (env, Some(prefiltered))
                } else {
                    // Non-equirectangular KTX2 textures (all PBR material maps) never need CPU
                    // RGBA8 decompression during decode; `.rgba()` decodes lazily only if called.
                    let env = environment::ImageLighting {
                        coefficients: [[0.; 4]; 9],
                        max_mip,
                        equirectangular: false,
                        prefiltered_ggx: false,
                        rgbm_range: 0.0,
                    };
                    (env, None)
                }
            }
        };
        Ok(Self {
            texture: decoded,
            base_rgba_cache,
            environment,
            prefiltered_ldr_mips,
        })
    }
}

#[path = "renderer_upload.rs"]
mod upload;
pub use upload::UploadProgress;

/// How the most recent host UI overlay frame reached the GPU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UiUploadMode {
    #[default]
    None,
    Skipped,
    Partial,
    Full,
}

/// Zero-allocation snapshot of per-frame renderer telemetry for host HUDs and diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct RenderFrameStats {
    pub sprite_quads: u32,
    pub culled_sprites: usize,
    pub sprite_batches: u32,
    pub ui_upload_mode: UiUploadMode,
    pub ui_upload_bytes: usize,
    pub ui_overlay_uploads: u64,
    pub present_mode: &'static str,
    pub backend: &'static str,
}

fn backend_label(backend: wgpu::Backend) -> &'static str {
    match backend {
        wgpu::Backend::Vulkan => "Vulkan",
        wgpu::Backend::Metal => "Metal",
        wgpu::Backend::Dx12 => "Dx12",
        wgpu::Backend::Gl => "Gl",
        wgpu::Backend::BrowserWebGpu => "BrowserWebGpu",
        wgpu::Backend::Noop => "Noop",
    }
}

fn present_mode_name(mode: wgpu::PresentMode) -> &'static str {
    match mode {
        wgpu::PresentMode::Fifo => "fifo",
        wgpu::PresentMode::FifoRelaxed => "fifo_relaxed",
        wgpu::PresentMode::Mailbox => "mailbox",
        wgpu::PresentMode::Immediate => "immediate",
        wgpu::PresentMode::AutoVsync => "auto_vsync",
        wgpu::PresentMode::AutoNoVsync => "auto_no_vsync",
    }
}

fn camera_bits(camera: &Camera) -> [u32; 11] {
    [
        camera.target.x.to_bits(),
        camera.target.y.to_bits(),
        camera.target.z.to_bits(),
        camera.yaw.to_bits(),
        camera.pitch.to_bits(),
        camera.distance.to_bits(),
        camera.ortho_height.to_bits(),
        camera.fov_y.to_bits(),
        camera.near.to_bits(),
        camera.far.to_bits(),
        u32::from(camera.perspective) | (u32::from(camera.flat_2d) << 1),
    ]
}

/// Telemetry snapshot for `wgpu::PipelineCache` status on `SceneRenderer`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct PipelineCacheStatus {
    pub supported: bool,
    pub active: bool,
    pub os_managed: bool,
    pub loaded_bytes: usize,
}

/// Host-supplied `wgpu::PipelineCache` attached to `SceneRenderer` during initialization
/// or runtime configuration.
#[derive(Default)]
pub struct PipelineCacheAttachment {
    pub cache: Option<wgpu::PipelineCache>,
    pub os_managed: bool,
    pub loaded_bytes: usize,
}

impl PipelineCacheAttachment {
    /// Default attachment when no disk-backed pipeline cache is supplied by the host.
    pub fn default_for_backend(backend: wgpu::Backend) -> Self {
        Self {
            cache: None,
            os_managed: matches!(backend, wgpu::Backend::Metal | wgpu::Backend::BrowserWebGpu),
            loaded_bytes: 0,
        }
    }
}

pub struct SceneRenderer {
    ui_views: ui_views::Views,
    ui_view_surfaces: Vec<engine_features::UiViewSurface>,
    #[cfg(test)]
    ui_view_updates: u64,
    pending_upload: Option<upload::PendingUpload>,
    #[cfg(target_arch = "wasm32")]
    canvas: web_sys::HtmlCanvasElement,
    #[cfg(not(target_arch = "wasm32"))]
    logical_size: [f32; 2],
    #[cfg(not(target_arch = "wasm32"))]
    ui_overlay: ui_overlay::Overlay,
    #[cfg(not(target_arch = "wasm32"))]
    ui_overlay_signature: Option<(u32, u32, u64, u64)>,
    #[cfg(not(target_arch = "wasm32"))]
    ui_overlay_uploads: u64,
    #[cfg(not(target_arch = "wasm32"))]
    last_ui_upload_mode: UiUploadMode,
    #[cfg(not(target_arch = "wasm32"))]
    last_ui_upload_bytes: usize,
    #[cfg(not(target_arch = "wasm32"))]
    supported_present_modes: Vec<wgpu::PresentMode>,
    backend_name: &'static str,
    adapter_kind: &'static str,
    adapter_info: wgpu::AdapterInfo,
    pipeline_cache_supported: bool,
    pipeline_cache_os_managed: bool,
    pipeline_cache_loaded_bytes: usize,
    pipeline_cache: Option<wgpu::PipelineCache>,
    surface: Option<wgpu::Surface<'static>>,
    #[cfg(not(target_arch = "wasm32"))]
    offscreen_output: Option<wgpu::TextureView>,
    #[cfg(not(target_arch = "wasm32"))]
    offscreen_ready: bool,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    scene_ldr: ScenePipelines,
    scene_hdr: Option<ScenePipelines>,
    /// The `Rgba8UnormSrgb` set, compiled when a configuration first needs it
    /// (`ensure_srgb_pipelines`) and counted in `pipeline_prepares`.
    scene_srgb: Option<ScenePipelines>,
    scene_builder: SceneBuilder,
    oit: Option<oit::Pipelines>,
    shadow_pipeline: pipelines::VertexPipelinePair,
    shadow_depth_only_pipeline: pipelines::VertexPipelinePair,
    shadow_clear_pipeline: wgpu::RenderPipeline,
    soft_depth_geometry_passes: u64,
    soft_depth_blit_passes: u64,
    depth_only_shadow_draws: u64,
    #[cfg(test)]
    force_soft_depth_geometry_pass: bool,
    #[cfg(test)]
    force_full_shadow_pipeline: bool,
    overlay_pipeline: wgpu::RenderPipeline,
    debug_depth_pipeline: wgpu::RenderPipeline,
    particle_buffer: wgpu::Buffer,
    particle_capacity: usize,
    particle_count: usize,
    effects_receipts: [usize; 3],
    decal_receiver_visits: usize,
    particle_culled: usize,
    particle_hidden: usize,
    particle_batch_count: usize,
    trail_buffer: wgpu::Buffer,
    trail_capacity: usize,
    trail_statistics: trails::Statistics,
    trail_vertex_count: usize,
    trail_batch_count: usize,
    white_sprite: wgpu::BindGroup,
    lighting2d_buffer: wgpu::Buffer,
    lighting2d_counts: [usize; 3],
    lighting2d_uploaded: Option<Box<lighting2d::Uniforms>>,
    #[cfg(test)]
    lighting2d_uploads: u64,
    sprite_buffer: wgpu::Buffer,
    sprite_capacity: usize,
    sprite_count: u32,
    sprite_batch_count: u32,
    sprite_visibility: sprites::VisibilityStatistics,
    sprite_batches: Arc<engine_model::SpriteBatches2d>,
    sprite_batches_revision: u64,
    empty_sprite_batches: Arc<engine_model::SpriteBatches2d>,
    interpolated_sprite_batches: Arc<engine_model::SpriteBatches2d>,
    validated_sprite_batch_pair: Option<(
        Arc<engine_model::SpriteBatches2d>,
        Arc<engine_model::SpriteBatches2d>,
    )>,
    static_sprite_batch_cache: StaticSpriteBatchCache,
    static_particle_cache: StaticParticleCache,
    large_sprite_chunk_hashes: Vec<[u8; 32]>,
    sprite_buffer_write_gen: u64,
    particle_buffer_write_gen: u64,
    textures_generation: u64,
    #[cfg(test)]
    sprite_buffer_uploads: u64,
    #[cfg(test)]
    particle_buffer_uploads: u64,
    #[cfg(test)]
    queue_submits: u64,
    post_passes: post::Passes,
    render_cache: Rc<RefCell<post::Cache>>,
    hdr_supported: bool,
    hdr_filterable: bool,
    view_formats_supported: bool,
    bc_textures_supported: bool,
    etc2_textures_supported: bool,
    active_hdr: bool,
    active_accumulation: post::Accumulation,
    /// The LUT grade of the draw in progress, resolved once from its configuration.
    grade: Option<lut::Grade>,
    active_view_size: [u32; 2],
    drawing_views: bool,
    post_pass_count: usize,
    direct_swapchain_composed: bool,
    outline_frame: outline::Frame,
    outline_pass_count: usize,
    /// The edge-test parameters of the last drawn view (the primary view draws last),
    /// for the native prepass capture.
    outline_params: Option<outline::Params>,
    /// Whether the last draw's primary camera was orthographic (the pixel receipt's
    /// `ortho_height` exists only then).
    pixel_ortho: bool,
    view_receipts: Vec<ViewReceipt>,
    presentation_time: f32,
    camera_buffer: wgpu::Buffer,
    camera_uniforms_uploaded: Option<Box<Uniforms>>,
    #[cfg(all(test, not(target_arch = "wasm32")))]
    camera_uniform_uploads: u64,
    camera_layout: wgpu::BindGroupLayout,
    camera_group: wgpu::BindGroup,
    /// Persistent per-secondary-view camera uniform slots (at most `MAX_RENDER_VIEWS = 4`),
    /// so multi-view frames record all views into one command encoder without clobbering
    /// `camera_buffer` and skip redundant per-view camera uploads across static frames.
    secondary_camera_uniforms: Vec<(wgpu::Buffer, wgpu::BindGroup, Option<Box<Uniforms>>)>,
    active_camera_slot: u8,
    shadow_group: wgpu::BindGroup,
    /// A 1x1 depth texture cleared to 1.0 until the first frame that needs the
    /// real directional map or local atlas (`stability::ensure_shadow_targets`).
    shadow_depth: wgpu::TextureView,
    local_shadow_depth: wgpu::TextureView,
    /// True until the current shadow depth texture has been cleared to 1.0 with no casters.
    shadow_depth_dirty: bool,
    local_shadow_depth_dirty: bool,
    /// Persistent per-face uniform buffers and bind groups for local shadow atlas faces.
    local_shadow_uniforms: Vec<(wgpu::Buffer, wgpu::BindGroup)>,
    local_shadow_uniforms_uploaded: Vec<Option<Box<Uniforms>>>,
    /// Persistent uniform buffer & bind group for directional shadow cascade 1 (far), allocated lazily when `cascades == 2`.
    far_shadow_uniforms: Option<(wgpu::Buffer, wgpu::BindGroup)>,
    far_shadow_uniforms_uploaded: Option<Box<Uniforms>>,
    shadow_sampler: wgpu::Sampler,
    shadow_alloc: stability::ShadowAlloc,
    /// The authored shadow box of the draw in progress; None is today's refit.
    shadow_settings: Option<engine_model::ShadowSettings>,
    snap_receipt: stability::SnapReceipt,
    pixel_sprite_receipt: pixel_sprites::Receipt,
    dither_skipped: usize,
    local_shadow_faces: usize,
    main_culled_draws: u32,
    main_culled_instances: u32,
    sprite_culled_quads: u32,
    culled_decals: u32,
    culled_trails: u32,
    culled_particles: u32,
    opaque_front_to_back_draws: u32,
    shadow_culled_draws: u32,
    shadow_culled_instances: u32,
    local_shadow_culled_draws: u32,
    local_shadow_culled_instances: u32,
    anisotropy_clamp: u16,
    mesh_instance_count: usize,
    mesh_batch_count: usize,
    lod_culled: usize,
    mesh_lod_receipts: Vec<MeshLodReceipt>,
    skin_layout: wgpu::BindGroupLayout,
    skin_pool: skin_pool::SkinPool,
    morph_gpu: crate::morph_gpu::GpuMorphPool,
    skin_draws: usize,
    /// Toon materials this frame whose authored row + offset lay past the atlas.
    toon_row_clamped: std::cell::Cell<u32>,
    skin_vertices: usize,
    skin_palettes_uploaded: usize,
    skin_palettes_skipped_unchanged: usize,
    skin_palettes_skipped_culled: usize,
    skin_bytes_uploaded: u64,
    total_skin_palettes_uploaded: u64,
    total_skin_palettes_skipped_unchanged: u64,
    total_skin_palettes_skipped_culled: u64,
    total_skin_bytes_uploaded: u64,
    texture_layout: wgpu::BindGroupLayout,
    soft_layout: wgpu::BindGroupLayout,
    white_texture: GpuTexture,
    brdf_lut_view: wgpu::TextureView,
    brdf_lut_sampler: wgpu::Sampler,
    environment_sampler: wgpu::Sampler,
    view_texture_sampler: wgpu::Sampler,
    environment_receipts: diagnostics::EnvironmentDraws,
    material_layout: wgpu::BindGroupLayout,
    shadow_layout: wgpu::BindGroupLayout,
    programs: Rc<RefCell<program_gpu::Cache>>,
    materials: material_cache::MaterialTable,
    retired_materials: material_cache::RetiredPool,
    surface_cache: FastMap<usize, ResolvedProgram>,
    cpu_staging: staging::Pool<Instance, sprites::Instance>,
    particle_scratch: particle_scratch::Pool,
    view_containers: ViewContainers,
    scene_bvh: bvh::SceneBvh,
    gpu_cull_caps: gpu_cull::GpuCullCapabilities,
    gpu_cull: Option<gpu_cull::GpuCuller>,
    hi_z: hi_z::HiZPyramid,
    z_prepass: z_prepass::ZPrepassState,
    tiled_lighting_caps: crate::tiled_lighting::TiledLightingCapabilities,
    tiled_culler: Option<crate::tiled_lighting::TiledLightCuller>,
    tiled_shadow_layout: Option<wgpu::BindGroupLayout>,
    tiled_shadow_group: Option<wgpu::BindGroup>,
    tiled_shadow_group_sync: (u64, u64),
    tiled_shadow_group_generation: u64,
    tiled_mesh_ldr: Option<TiledMeshPipelines>,
    tiled_mesh_hdr: Option<TiledMeshPipelines>,
    tiled_mesh_srgb: Option<TiledMeshPipelines>,
    tiled_mesh_msaa_ldr: Option<TiledMeshPipelines>,
    tiled_mesh_msaa_hdr: Option<TiledMeshPipelines>,
    tiled_oit_mesh: Option<oit::MeshPair>,
    opaque_bundles: render_bundle::OpaqueBundleCache,
    surface_generation: u64,
    shadow_group_generation: u64,
    instance_buffer_generation: u64,
    instance_data_revision: u64,
    opaque_instance_data_revision: u64,
    static_opaque_instance_data_revision: u64,
    static_promotion_revision: u64,
    dynamic_opaque_instance_data_revision: u64,
    retained_scene: retained_scene::RetainedScene,
    skin_pool_generation: u64,
    morph_pool_generation: u64,
    morph_data_revision: u64,
    geometry_generation: u64,
    material_alpha_test_generation: u64,
    instance_set_generation: u64,
    next_static_buffer_id: u64,
    prepared_transforms: Vec<PreparedTransform>,
    prepared_transforms_key: Option<(usize, usize)>,
    frame_prep: FramePrep,
    shadow_cache: ShadowMapCache,
    frame_lights: Option<FrameLightsCache>,
    material_binding_creations: u64,
    material_binding_reuses: u64,
    material_uniform_upload_bytes: u64,
    copied_view_entities: u64,
    textures: AssetMap<TextureId, TextureAsset>,
    view_textures: Vec<(String, GpuTexture)>,
    instance_buffer: wgpu::Buffer,
    instance_capacity: usize,
    instance_upload_cache: UploadCache<Instance>,
    particle_upload_cache: UploadCache<sprites::Instance>,
    sprite_upload_cache: UploadCache<sprites::Instance>,
    trail_upload_cache: UploadCache<trails::Vertex>,
    line_upload_cache: UploadCache<LineVertex>,
    instance_tables: BTreeMap<String, engine_model::instances::InstanceTable>,
    instance_sets: BTreeMap<String, instance_sets::CachedSet>,
    instance_set_receipts: Vec<InstanceSetReceipt>,
    burst_receipts: Vec<serde_json::Value>,
    vat_pipeline: Option<crate::vat::VatCrowdPipeline>,
    vat_shadow_cameras: Option<[wgpu::Buffer; 2]>,
    vat_atlases: BTreeMap<String, LoadedVatAtlas>,
    vat_instance_pool: Vec<crate::vat::VatInstanceBuffer>,
    vat_instance_scratch: Vec<crate::vat::VatCrowdInstance>,
    vat_prepared_draws: Vec<PreparedVatCrowdDraw>,
    vat_shadow_bounds: Option<(Vec3, Vec3)>,
    vat_shadow_revision: u64,
    vat_shadow_cached_revision: u64,
    vat_shadow_last_hash: u64,
    vat_last_draws: u32,
    vat_last_instances: u32,
    vat_last_shadow_draws: u32,
    vat_last_shadow_instances: u32,
    presentation_tick: u64,
    presentation_fraction: f32,
    burst_scale: f32,
    instance_set_uploads: u64,
    line_buffer: wgpu::Buffer,
    cube: Mesh,
    sphere: Mesh,
    curved: [Mesh; 3],
    assets: AssetMap<MeshId, Asset>,
    terrain_meshes: AssetMap<TerrainId, Vec<Mesh>>,
    procedural_meshes: AssetMap<ProceduralId, Mesh>,
    gpu_particles_supported: bool,
    gpu_particles: Rc<RefCell<gpu_particles::State>>,
    gpu_particle_receipts: Vec<serde_json::Value>,
    gpu_particles_population: String,
    terrain_active: BTreeSet<String>,
    terrain_receipts: Vec<TerrainReceipt>,
    terrain_hashes: terrain::SourceHashes,
    morph_pool: Vec<(usize, wgpu::Buffer, UploadCache<Vertex>)>,
    morph_uploads: usize,
    morph_vertices: usize,
    cpu_morph_vertices: usize,
    camera: Camera,
    camera_revision: u64,
    last_camera_bits: [u32; 11],
    snapping_primary: bool,
    render_camera: Camera,
    view_projection: Mat4,
    capabilities: serde_json::Value,
    selected: String,
    fault: Arc<Mutex<Option<String>>>,
    lost: status::LostSlot,
    /// Render pipelines created after the renderer was; lazily created
    /// presentation pipelines (toon, outline) count themselves here.
    pipeline_prepares: u32,
    frame_count: u32,
    light_count: usize,
    max_dimension: u32,
    shadow_size: u32,
    grid: bool,
    gizmos: bool,
    clear_color: [f32; 3],
    shadows: bool,
    light_direction: Vec3,
    light_color: Vec3,
    ambient: Vec3,
    exposure: f32,
    fog_color: Vec3,
    fog_density: f32,
    fog_height_falloff: f32,
    fog_base_height: f32,
    fog_sun_scatter: f32,
    fog_start_distance: f32,
    ibl_specular: f32,
    hemisphere_ambient: f32,
    specular_aa: f32,
    contact_shadow: f32,
    edge_glow: f32,
    moldpack_wind: moldpack::MoldPackWindParams,
    sky_settings: engine_model::SkySettings,
    sky_pass: sky::Sky,
    resource_limits: engine_model::ResourceLimits,
    texture_lru_clock: u64,
    texture_lru_evictions: u64,
    gpu_profiler: crate::gpu_profiler::GpuProfiler,
    dynamic_resolution: crate::dynamic_resolution::DynamicResolutionController,
    material_cache_surgical_invalidations: u64,
    material_cache_retained_on_update: u64,
    shader_cache: crate::shader_cache::ShaderModuleCache,
    gpu_mipmaps: crate::gpu_mipmaps::GpuMipmapGenerator,
    gpu_pre_skinning: crate::gpu_skinning::GpuPreSkinner,
    pre_skinned_slices: FastMap<(Geometry, u32), crate::gpu_skinning::PreSkinnedSlice>,
    material_table: crate::material_table::GpuMaterialTable,
    material_table_flushed_dirty_this_frame: bool,
    bindless_textures: crate::bindless_textures::BindlessTextureTable,
    specialized_pipelines: pipelines::SpecializedMeshPipelines,
    #[cfg(not(target_arch = "wasm32"))]
    bindless_pipelines: pipelines::BindlessMaterialPipelines,
    mega_buffer: crate::mega_buffer::GeometryMegaBuffer,
}

pub(super) struct LoadedVatAtlas {
    pub(super) gpu_atlas: crate::vat::VatGpuAtlas,
    pub(super) gpu_mesh: crate::vat::VatGpuMesh,
    pub(super) clips: Vec<crate::vat::VatPackedClip>,
    pub(super) local_bounds: (Vec3, Vec3),
    pub(super) color_bind_group: wgpu::BindGroup,
    pub(super) shadow_bind_groups: [wgpu::BindGroup; 2],
}

pub(super) struct PreparedVatCrowdDraw {
    pub(super) atlas_id: String,
    pub(super) pool_slot: usize,
    pub(super) instance_count: u32,
    pub(super) cast_shadows: bool,
}

impl SceneRenderer {
    #[inline]
    pub(super) fn active_camera_group(&self) -> &wgpu::BindGroup {
        if self.active_camera_slot == 0 {
            &self.camera_group
        } else {
            &self.secondary_camera_uniforms[(self.active_camera_slot - 1) as usize].1
        }
    }

    /// Submit any open command encoder from prior views before overwriting a shared GPU buffer.
    #[inline]
    pub(super) fn flush_open_encoder(&mut self, open_encoder: &mut Option<wgpu::CommandEncoder>) {
        if let Some(encoder) = open_encoder.take() {
            if self.bindless_textures.is_enabled() && self.material_table.has_dirty() {
                self.material_table.flush(&self.queue);
                self.material_table_flushed_dirty_this_frame = true;
            }
            self.queue.submit([encoder.finish()]);
            #[cfg(test)]
            {
                self.queue_submits += 1;
            }
        }
    }

    fn logical_viewport(&self) -> [f32; 2] {
        #[cfg(target_arch = "wasm32")]
        {
            [
                self.canvas.client_width().max(1) as f32,
                self.canvas.client_height().max(1) as f32,
            ]
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.logical_size
        }
    }

    /// Set logical UI units separately from physical surface pixels (HiDPI).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_logical_size(&mut self, size: [f32; 2]) -> Result<(), RenderError> {
        if size.iter().any(|value| !value.is_finite() || *value <= 0.) {
            return Err(error(
                "Logical viewport dimensions must be finite and positive",
            ));
        }
        self.logical_size = size;
        Ok(())
    }

    /// Select a surface present mode from `supported`, falling back gracefully to `Fifo`.
    /// `None` represents `"auto"`, preferring `Mailbox` when available and otherwise `Fifo`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn select_present_mode(
        requested: Option<wgpu::PresentMode>,
        supported: &[wgpu::PresentMode],
    ) -> wgpu::PresentMode {
        if let Some(mode) = requested {
            if supported.contains(&mode) {
                return mode;
            }
        } else if supported.contains(&wgpu::PresentMode::Mailbox) {
            return wgpu::PresentMode::Mailbox;
        }
        if supported.contains(&wgpu::PresentMode::Fifo) {
            wgpu::PresentMode::Fifo
        } else {
            supported
                .first()
                .copied()
                .unwrap_or(wgpu::PresentMode::Fifo)
        }
    }

    /// The currently configured surface present mode.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn present_mode(&self) -> wgpu::PresentMode {
        self.config.present_mode
    }

    /// Surface present modes reported by the adapter when the surface was created.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn supported_present_modes(&self) -> &[wgpu::PresentMode] {
        &self.supported_present_modes
    }

    /// Desired swapchain frame latency for `mode`: `1` for low-latency non-vsync/triple-buffered
    /// modes (`Mailbox`, `Immediate`, `AutoNoVsync`) and `2` for vsync-paced modes (`Fifo`,
    /// `FifoRelaxed`, `AutoVsync`).
    pub fn desired_frame_latency_for_present_mode(mode: wgpu::PresentMode) -> u32 {
        match mode {
            wgpu::PresentMode::Mailbox
            | wgpu::PresentMode::Immediate
            | wgpu::PresentMode::AutoNoVsync => 1,
            wgpu::PresentMode::Fifo
            | wgpu::PresentMode::FifoRelaxed
            | wgpu::PresentMode::AutoVsync => 2,
        }
    }

    /// Configure the surface present mode (`None` = auto: Mailbox if supported, else Fifo),
    /// falling back to `Fifo` if the requested mode is unsupported. Reconfigures the surface
    /// immediately only when the active mode or desired frame latency changes.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_present_mode(&mut self, requested: Option<wgpu::PresentMode>) -> wgpu::PresentMode {
        let chosen = Self::select_present_mode(requested, &self.supported_present_modes);
        let latency = Self::desired_frame_latency_for_present_mode(chosen);
        if self.config.present_mode != chosen
            || self.config.desired_maximum_frame_latency != latency
        {
            self.config.present_mode = chosen;
            self.config.desired_maximum_frame_latency = latency;
            if let Some(surface) = &self.surface {
                surface.configure(&self.device, &self.config);
            }
        }
        chosen
    }

    /// Number of host UI overlay GPU uploads performed by this renderer instance.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn ui_overlay_uploads(&self) -> u64 {
        self.ui_overlay_uploads
    }

    /// Shadow-casting draws culled by directional cascade frustum culling on the last primary frame.
    pub fn shadow_culled_draws(&self) -> u32 {
        self.shadow_culled_draws
    }

    /// 3D draws culled by main-camera frustum culling on the last primary frame.
    pub fn main_culled_draws(&self) -> u32 {
        self.main_culled_draws
    }

    /// 2D sprite & tilemap quads culled by viewport frustum culling on the last primary frame.
    pub fn sprite_culled_quads(&self) -> u32 {
        self.sprite_culled_quads
    }

    /// 3D decals culled by viewport frustum culling on the last primary frame.
    pub fn culled_decals(&self) -> u32 {
        self.culled_decals
    }

    /// Trail strips culled by viewport frustum culling on the last primary frame.
    pub fn culled_trails(&self) -> u32 {
        self.culled_trails
    }

    /// Particle instances culled by viewport frustum culling on the last primary frame.
    pub fn culled_particles(&self) -> u32 {
        self.culled_particles
    }

    /// 3D instances culled by main-camera frustum culling on the last primary frame.
    pub fn main_culled_instances(&self) -> u32 {
        self.main_culled_instances
    }

    /// Enable or disable cached `wgpu::RenderBundle` recording for opaque camera passes.
    pub fn set_render_bundles_enabled(&mut self, enabled: bool) {
        if self.opaque_bundles.enabled != enabled {
            self.opaque_bundles.enabled = enabled;
            self.opaque_bundles.invalidate();
            self.shadow_cache.invalidate_all();
        }
    }

    /// Enable or disable static directional & local shadow-map render caching.
    pub fn set_shadow_cache_enabled(&mut self, enabled: bool) {
        if self.shadow_cache.enabled != enabled {
            self.shadow_cache.enabled = enabled;
            self.shadow_cache.invalidate_all();
        }
    }

    /// Whether static directional & local shadow-map render caching is currently enabled.
    pub fn shadow_cache_enabled(&self) -> bool {
        self.shadow_cache.enabled
    }

    /// Cumulative directional + local shadow render passes executed on GPU.
    pub fn shadow_passes_rendered(&self) -> u64 {
        self.shadow_cache.shadow_passes_rendered
    }

    /// Cumulative directional + local shadow render passes skipped via static shadow-map cache hits.
    pub fn shadow_passes_skipped_cached(&self) -> u64 {
        self.shadow_cache.shadow_passes_skipped_cached
    }

    /// Cumulative directional shadow cascades rasterized on GPU.
    pub fn directional_cascades_rendered(&self) -> u64 {
        self.shadow_cache.directional_cascades_rendered
    }

    /// Cumulative directional shadow cascades skipped via static shadow-map cache hits.
    pub fn directional_cascades_skipped_cached(&self) -> u64 {
        self.shadow_cache.directional_cascades_skipped_cached
    }

    /// Cumulative local shadow-atlas faces rasterized on GPU.
    pub fn local_shadow_faces_rendered(&self) -> u64 {
        self.shadow_cache.local_shadow_faces_rendered
    }

    /// Cumulative local shadow-atlas faces skipped via static shadow-map cache hits.
    pub fn local_shadow_faces_skipped_cached(&self) -> u64 {
        self.shadow_cache.local_shadow_faces_skipped_cached
    }

    /// Cumulative static shadow faces/cascades preserved via cache hits while dynamic actors moved.
    pub fn static_shadow_faces_preserved(&self) -> u64 {
        self.shadow_cache.static_shadow_faces_preserved
    }

    /// Enable or disable the persistent retained GPU scene fast-path behind `SceneRenderer`.
    pub fn set_retained_scene_enabled(&mut self, enabled: bool) {
        if self.retained_scene.enabled != enabled {
            self.retained_scene.enabled = enabled;
            self.retained_scene.stats.enabled = enabled;
            if !enabled {
                self.retained_scene.clear();
            }
            self.shadow_cache.invalidate_all();
        }
    }

    /// Whether the persistent retained GPU scene is enabled.
    pub fn retained_scene_enabled(&self) -> bool {
        self.retained_scene.enabled
    }

    /// Clear all cached entity slots and static/dynamic GPU layout in the retained scene.
    pub fn clear_retained_scene(&mut self) {
        self.retained_scene.clear();
        self.shadow_cache.invalidate_all();
    }

    /// Current telemetry snapshot for the persistent retained GPU scene.
    pub fn retained_scene_stats(&self) -> retained_scene::RetainedSceneStats {
        self.retained_scene.stats()
    }

    /// Enable or disable GPU compute frustum culling when supported by the adapter.
    pub fn set_gpu_culling_enabled(&mut self, enabled: bool) {
        if let Some(culler) = &mut self.gpu_cull
            && culler.enabled != enabled
        {
            culler.enabled = enabled;
            culler.invalidate_cached_dispatch();
            self.hi_z.invalidate();
            self.opaque_bundles.invalidate();
            self.shadow_cache.invalidate_all();
        }
    }

    /// Enable or disable the opt-in opaque depth pre-pass + `CompareFunction::Equal`
    /// opaque color pass on primary non-pixel views (default `false`).
    pub fn set_depth_prepass_enabled(&mut self, enabled: bool) {
        if self.z_prepass.enabled != enabled {
            self.z_prepass.enabled = enabled;
            self.opaque_bundles.invalidate();
        }
    }

    /// Whether the opt-in opaque depth pre-pass is currently enabled.
    pub fn depth_prepass_enabled(&self) -> bool {
        self.z_prepass.enabled
    }

    /// Enable or disable opt-in previous-frame Hi-Z depth pyramid & GPU occlusion culling
    /// (default `false`; gracefully no-ops on WebGL2 / adapters lacking GPU compute culling).
    pub fn set_hi_z_occlusion_enabled(&mut self, enabled: bool) {
        if self.hi_z.set_enabled(enabled) {
            if let Some(culler) = &mut self.gpu_cull {
                culler.invalidate_cached_dispatch();
            }
            self.opaque_bundles.invalidate();
        }
    }

    /// Whether previous-frame Hi-Z GPU occlusion culling is currently enabled on this adapter.
    pub fn hi_z_occlusion_enabled(&self) -> bool {
        self.hi_z.enabled()
    }

    /// Whether the active adapter/device supports GPU compute frustum culling + `draw_indexed_indirect`.
    pub fn gpu_culling_supported(&self) -> bool {
        self.gpu_cull_caps.supported
    }

    /// Whether the active adapter/device supports coalesced `multi_draw_indexed_indirect`.
    pub fn multi_draw_indirect_supported(&self) -> bool {
        self.gpu_cull_caps.multi_draw_indirect
    }

    /// Enable or disable `multi_draw_indexed_indirect` batch coalescing when supported.
    pub fn set_multi_draw_indirect_enabled(&mut self, enabled: bool) {
        if let Some(culler) = &mut self.gpu_cull
            && culler.mdi_enabled != enabled
        {
            culler.mdi_enabled = enabled;
            self.opaque_bundles.invalidate();
            self.shadow_cache.invalidate_all();
        }
    }

    /// Cumulative coalesced `multi_draw_indexed_indirect` camera calls (`draw_count > 1`).
    pub fn mdi_draw_calls(&self) -> u64 {
        self.gpu_cull
            .as_ref()
            .map_or(0, gpu_cull::GpuCuller::mdi_draw_calls)
    }

    /// Cumulative camera indirect draw calls eliminated by MDI coalescing.
    pub fn mdi_coalesced_draws(&self) -> u64 {
        self.gpu_cull
            .as_ref()
            .map_or(0, gpu_cull::GpuCuller::mdi_coalesced_draws)
    }

    /// Cumulative shadow indirect draw calls eliminated by MDI coalescing.
    pub fn shadow_mdi_coalesced_draws(&self) -> u64 {
        self.gpu_cull
            .as_ref()
            .map_or(0, gpu_cull::GpuCuller::shadow_mdi_coalesced_draws)
    }

    /// Cumulative legacy full-scene `SoftDepth` geometry rasterization passes (WebGL2 fallback).
    pub fn soft_depth_geometry_passes(&self) -> u64 {
        self.soft_depth_geometry_passes
    }

    /// Cumulative 1-triangle hardware depth -> packed `soft_depth` blit passes (native/WebGPU).
    pub fn soft_depth_blit_passes(&self) -> u64 {
        self.soft_depth_blit_passes
    }

    /// Cumulative shadow draws rendered with the fragment-less backface-culled depth-only pipeline.
    pub fn depth_only_shadow_draws(&self) -> u64 {
        self.depth_only_shadow_draws
    }

    /// Multi-LOD batches processed by GPU distance-based LOD selection in the last view.
    pub fn gpu_lod_batches(&self) -> u32 {
        self.gpu_cull
            .as_ref()
            .map_or(0, gpu_cull::GpuCuller::last_view_lod_batches)
    }

    /// Total instances routed by GPU distance-based LOD selection in the last view.
    pub fn gpu_lod_instances(&self) -> u32 {
        self.gpu_cull
            .as_ref()
            .map_or(0, gpu_cull::GpuCuller::last_view_lod_instances)
    }

    /// Cumulative opaque `wgpu::RenderBundle` cache hits across views.
    pub fn render_bundle_hits(&self) -> u64 {
        self.opaque_bundles.hits
    }

    /// Cumulative opaque `wgpu::RenderBundle` cache misses (rebuilds) across views.
    pub fn render_bundle_misses(&self) -> u64 {
        self.opaque_bundles.misses
    }

    /// Cumulative opaque `wgpu::RenderBundle` explicit cache invalidations.
    pub fn render_bundle_invalidations(&self) -> u64 {
        self.opaque_bundles.invalidations
    }

    /// Cumulative shadow `wgpu::RenderBundle` cache hits across directional cascades and local faces.
    pub fn shadow_render_bundle_hits(&self) -> u64 {
        self.opaque_bundles.shadow_hits
    }

    /// Cumulative shadow `wgpu::RenderBundle` cache misses (rebuilds) across directional cascades and local faces.
    pub fn shadow_render_bundle_misses(&self) -> u64 {
        self.opaque_bundles.shadow_misses
    }

    /// Cumulative shadow `wgpu::RenderBundle` explicit cache invalidations.
    pub fn shadow_render_bundle_invalidations(&self) -> u64 {
        self.opaque_bundles.shadow_invalidations
    }

    /// Cumulative GPU compute frustum-culling pass dispatches for camera opaque views.
    pub fn gpu_cull_dispatches(&self) -> u64 {
        self.gpu_cull
            .as_ref()
            .map_or(0, gpu_cull::GpuCuller::dispatches)
    }

    /// Cumulative GPU compute frustum-culling pass dispatches for shadow passes.
    pub fn shadow_gpu_cull_dispatches(&self) -> u64 {
        self.gpu_cull
            .as_ref()
            .map_or(0, gpu_cull::GpuCuller::shadow_dispatches)
    }

    /// Cumulative skipped GPU compute frustum-culling dispatches for unchanged shadow passes.
    pub fn shadow_gpu_cull_skipped_dispatches(&self) -> u64 {
        self.gpu_cull
            .as_ref()
            .map_or(0, gpu_cull::GpuCuller::shadow_skipped_dispatches)
    }

    /// Opaque 3D batches drawn in front-to-back Early-Z order on the last primary frame.
    pub fn opaque_front_to_back_draws(&self) -> u32 {
        self.opaque_front_to_back_draws
    }

    /// Shadow-casting instances culled by directional cascade frustum culling on the last primary frame.
    pub fn shadow_culled_instances(&self) -> u32 {
        self.shadow_culled_instances
    }

    /// Shadow-casting draws culled by 12-face local shadow atlas perspective frustum culling on the last primary frame.
    pub fn local_shadow_culled_draws(&self) -> u32 {
        self.local_shadow_culled_draws
    }

    /// Shadow-casting instances culled by 12-face local shadow atlas perspective frustum culling on the last primary frame.
    pub fn local_shadow_culled_instances(&self) -> u32 {
        self.local_shadow_culled_instances
    }

    /// Zero-allocation snapshot of the latest frame's sprite/UI/backend statistics.
    pub fn frame_stats(&self) -> RenderFrameStats {
        #[cfg(not(target_arch = "wasm32"))]
        let (ui_upload_mode, ui_upload_bytes, ui_overlay_uploads) = (
            self.last_ui_upload_mode,
            self.last_ui_upload_bytes,
            self.ui_overlay_uploads,
        );
        #[cfg(target_arch = "wasm32")]
        let (ui_upload_mode, ui_upload_bytes, ui_overlay_uploads) = (UiUploadMode::None, 0, 0);
        RenderFrameStats {
            sprite_quads: self.sprite_count,
            culled_sprites: self.sprite_culled_quads as usize,
            sprite_batches: self.sprite_batch_count,
            ui_upload_mode,
            ui_upload_bytes,
            ui_overlay_uploads,
            present_mode: present_mode_name(self.config.present_mode),
            backend: self.backend_name,
        }
    }

    /// Monotonic revision counter that increments only when `camera_json()`'s state changes.
    pub fn camera_revision(&self) -> u64 {
        self.camera_revision
    }

    /// Upload straight-alpha, sRGB RGBA8 UI pixels. UI remains host-owned presentation.
    /// Identical consecutive buffers skip the GPU texture upload.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_ui_overlay(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), RenderError> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4));
        let signature = (width > 0 && height > 0 && expected == Some(rgba.len()))
            .then(|| overlay_signature(width, height, rgba));
        if signature.is_some() && self.ui_overlay_signature == signature {
            self.last_ui_upload_mode = UiUploadMode::Skipped;
            self.last_ui_upload_bytes = 0;
            return Ok(());
        }
        self.ui_overlay
            .upload(&self.device, &self.queue, [width, height], rgba)?;
        self.ui_overlay_signature = signature;
        self.ui_overlay_uploads = self.ui_overlay_uploads.saturating_add(1);
        self.last_ui_upload_mode = UiUploadMode::Full;
        self.last_ui_upload_bytes = rgba.len();
        Ok(())
    }

    /// Replace a rectangle of the uploaded overlay texture (straight-alpha sRGB RGBA8). Rejected
    /// before any device call when the region is not inside the texture.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_ui_overlay_region(
        &mut self,
        origin: [u32; 2],
        size: [u32; 2],
        rgba: &[u8],
    ) -> Result<(), RenderError> {
        self.ui_overlay
            .upload_region(&self.queue, origin, size, rgba)?;
        self.ui_overlay_signature = None;
        self.ui_overlay_uploads = self.ui_overlay_uploads.saturating_add(1);
        self.last_ui_upload_mode = UiUploadMode::Partial;
        self.last_ui_upload_bytes = rgba.len();
        Ok(())
    }

    /// The device and queue this renderer draws with, for host passes that paint into
    /// [`Self::ui_overlay_canvas`].
    #[cfg(not(target_arch = "wasm32"))]
    pub fn gpu_handles(&self) -> (wgpu::Device, wgpu::Queue) {
        (self.device.clone(), self.queue.clone())
    }

    /// The overlay as a `Rgba8Unorm` render target the host paints on this renderer's device:
    /// sRGB-encoded colour, premultiplied alpha. It is composited like uploaded pixels and keeps
    /// its content between frames. The flag is true when it was just created and must be painted.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn ui_overlay_canvas(
        &mut self,
        size: [u32; 2],
    ) -> Result<(wgpu::TextureView, bool), RenderError> {
        self.ui_overlay_signature = None;
        self.ui_overlay.canvas(&self.device, size)
    }

    /// Record the bytes the host uploaded to paint the overlay canvas; 0 is a reused canvas.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn record_ui_overlay_canvas(&mut self, bytes: usize) {
        if bytes == 0 {
            return self.mark_ui_overlay_skipped();
        }
        self.ui_overlay_uploads = self.ui_overlay_uploads.saturating_add(1);
        self.last_ui_upload_mode = UiUploadMode::Partial;
        self.last_ui_upload_bytes = bytes;
    }

    /// Record that the host skipped uploading an unchanged overlay frame.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn mark_ui_overlay_skipped(&mut self) {
        self.last_ui_upload_mode = UiUploadMode::Skipped;
        self.last_ui_upload_bytes = 0;
    }

    /// Draw the overlay texture with its top-left at `origin_px` (surface pixels) and every
    /// texel as a `scale` x `scale` block, clipped to the surface. Kept until the overlay is cleared.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_ui_overlay_placement(&mut self, origin_px: [u32; 2], scale: u32) {
        self.ui_overlay.set_placement(origin_px, scale);
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Device-only sampling policy. Hosts select nearest for bitmap-containing
    /// frames; the default remains linear for legacy vector/text UI.
    pub fn set_ui_overlay_nearest(&mut self, nearest: bool) {
        self.ui_overlay.set_nearest(nearest);
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub fn clear_ui_overlay(&mut self) {
        self.ui_overlay.clear();
        self.ui_overlay_signature = None;
        self.last_ui_upload_mode = UiUploadMode::None;
        self.last_ui_upload_bytes = 0;
    }

    /// Whether this renderer initialized on a `"hardware"` or `"software"` wgpu adapter.
    pub fn adapter_kind(&self) -> &'static str {
        self.adapter_kind
    }

    /// Borrow the underlying `wgpu::Device` owned by this renderer.
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// Borrow the active adapter's `wgpu::AdapterInfo`.
    pub fn adapter_info(&self) -> &wgpu::AdapterInfo {
        &self.adapter_info
    }

    /// Borrow the active `wgpu::PipelineCache`, if any, so hosts can persist its blob on shutdown.
    pub fn pipeline_cache(&self) -> Option<&wgpu::PipelineCache> {
        self.pipeline_cache.as_ref()
    }

    /// Attach or replace the optional `wgpu::PipelineCache` used for subsequent pipeline creation.
    pub fn set_pipeline_cache(&mut self, attachment: PipelineCacheAttachment) {
        self.pipeline_cache_os_managed = attachment.os_managed;
        self.pipeline_cache_loaded_bytes = attachment.loaded_bytes;
        self.pipeline_cache = attachment.cache;
        self.scene_builder
            .set_pipeline_cache(self.pipeline_cache.clone());
        self.sky_pass
            .set_pipeline_cache(self.pipeline_cache.clone());
        self.hi_z.set_pipeline_cache(self.pipeline_cache.clone());
        self.gpu_mipmaps
            .set_pipeline_cache(self.pipeline_cache.clone());
        self.gpu_pre_skinning
            .set_pipeline_cache(self.pipeline_cache.clone());
    }

    /// Snapshot of `wgpu::PipelineCache` support and disk-preload status.
    pub fn pipeline_cache_status(&self) -> PipelineCacheStatus {
        PipelineCacheStatus {
            supported: self.pipeline_cache_supported,
            active: self.pipeline_cache.is_some(),
            os_managed: self.pipeline_cache_os_managed,
            loaded_bytes: self.pipeline_cache_loaded_bytes,
        }
    }

    /// Latest non-blocking GPU timestamp pass timings (zero-overhead default when unsupported).
    pub fn gpu_pass_timings(&self) -> crate::GpuPassTimings {
        self.gpu_profiler.timings()
    }

    /// Telemetry snapshot for the deduplicated GPU material storage buffer table.
    pub fn material_table_stats(&self) -> crate::GpuMaterialTableStats {
        self.material_table.stats()
    }

    /// Enable or disable admission of newly imported static meshes into the shared
    /// static geometry mega-buffer (no-op on adapters without `BASE_VERTEX`, e.g. WebGL2).
    pub fn set_mega_buffer_enabled(&mut self, enabled: bool) {
        if self.mega_buffer.set_enabled(enabled) {
            self.opaque_bundles.invalidate();
            self.shadow_cache.invalidate_all();
        }
    }

    /// Telemetry snapshot for the shared static geometry mega-buffer.
    pub fn mega_buffer_stats(&self) -> crate::mega_buffer::MegaBufferStats {
        self.mega_buffer.stats()
    }

    /// Free any mega-buffer sub-allocations owned by `asset`'s parts.
    fn free_asset_mega_allocations(&mut self, asset: &mut Asset) {
        for part in &mut asset.parts {
            if let Some(alloc) = part.mega_alloc.take() {
                self.mega_buffer.free(alloc);
            }
        }
    }

    /// Telemetry snapshot for portable GPU mipmap pyramid generation.
    pub fn gpu_mipmap_stats(&self) -> crate::GpuMipmapStats {
        self.gpu_mipmaps.stats()
    }

    /// Enable or disable the opt-in bindless 2D texture descriptor table when supported by the
    /// active adapter (gracefully stays disabled on `wasm32`, WebGL2, or unsupported adapters).
    pub fn set_bindless_textures_enabled(&mut self, enabled: bool) {
        let was_enabled = self.bindless_textures.is_enabled();
        self.bindless_textures.set_enabled(enabled);
        if self.bindless_textures.is_enabled() != was_enabled {
            self.opaque_bundles.invalidate();
        }
    }

    /// Resolve the bindless texture descriptor slot index (`1..capacity`) for a currently loaded
    /// external texture ID, or `None` if bindless textures are disabled/unsupported, the texture
    /// is not loaded, or the table overflowed to fallback slot `0`.
    pub fn bindless_texture_slot(&self, id: &str) -> Option<u32> {
        let handle = self.textures.get_id(id)?;
        self.bindless_textures.slot_for(handle.0)
    }

    /// Telemetry snapshot for the opt-in bindless 2D texture descriptor table.
    pub fn bindless_textures_stats(&self) -> crate::bindless_textures::BindlessTextureStats {
        self.bindless_textures.stats()
    }

    /// Lazily build (or reuse) the bindless material + 2D texture descriptor `wgpu::BindGroup`,
    /// padding reserved slot `0` and all vacant slots with the renderer's 1x1 white fallback
    /// texture.
    pub fn ensure_bindless_textures_bind_group(&mut self) -> Option<&wgpu::BindGroup> {
        if let Some(material_buffer) = self.material_table.buffer() {
            self.bindless_textures.ensure_material_bind_group(
                &self.device,
                material_buffer,
                &self.white_texture.linear,
                &self.white_texture.sampler,
                &self.brdf_lut_view,
                &self.brdf_lut_sampler,
                &self.environment_sampler,
            )
        } else {
            self.bindless_textures.ensure_bind_group(
                &self.device,
                &self.white_texture.linear,
                &self.white_texture.sampler,
            )
        }
    }

    /// True on native/WebGPU adapters where specialized fragment shader permutations are used
    /// instead of the monolithic WebGL2 shader.
    #[inline]
    pub(super) fn use_specialized_mesh_permutations(&self) -> bool {
        self.backend_name != "Gl"
    }

    /// Lazily compile a specialized mesh pipeline permutation for non-bindless opaque draws on
    /// native/WebGPU adapters (skipped on WebGL2 fallback).
    pub(super) fn ensure_specialized_mesh_pipeline(
        &mut self,
        format: wgpu::TextureFormat,
        sample_count: u32,
        permutation: program_shader::ShaderPermutation,
        tiled: bool,
        need_equal: bool,
    ) {
        if !self.use_specialized_mesh_permutations()
            || permutation == program_shader::ShaderPermutation::Monolithic
        {
            return;
        }
        self.specialized_pipelines.ensure(
            pipelines::SpecializedMeshPipelineInputs {
                device: &self.device,
                shader_cache: &mut self.shader_cache,
                camera_layout: &self.camera_layout,
                shadow_layout: &self.shadow_layout,
                tiled_shadow_layout: self.tiled_shadow_layout.as_ref(),
                material_layout: &self.material_layout,
                skin_layout: &self.skin_layout,
                pipeline_cache: self.pipeline_cache.as_ref(),
            },
            format,
            sample_count,
            permutation,
            tiled,
            need_equal,
        );
    }

    /// Lazily prepare the native bindless PBR pipeline variant(s) and combined `@group(2)`
    /// bind group before recording an opaque color pass. Returns `true` when ready.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn ensure_bindless_material_pass_resources(
        &mut self,
        format: wgpu::TextureFormat,
        sample_count: u32,
        tiled: bool,
        need_equal: bool,
        need_basic: bool,
        need_advanced: bool,
    ) -> bool {
        if !self.bindless_textures.is_enabled() || !self.material_table.is_supported() {
            return false;
        }
        if tiled && self.tiled_shadow_layout.is_none() {
            return false;
        }
        let Some(material_buffer) = self.material_table.buffer() else {
            return false;
        };
        if self
            .bindless_textures
            .ensure_material_bind_group(
                &self.device,
                material_buffer,
                &self.white_texture.linear,
                &self.white_texture.sampler,
                &self.brdf_lut_view,
                &self.brdf_lut_sampler,
                &self.environment_sampler,
            )
            .is_none()
        {
            return false;
        }
        let capacity = self.bindless_textures.capacity();
        let Some(bindless_material_layout) = self
            .bindless_textures
            .ensure_material_bind_group_layout(&self.device)
        else {
            return false;
        };
        let mut ready = true;
        if need_basic {
            ready &= self.bindless_pipelines.ensure(
                pipelines::BindlessMaterialPipelineInputs {
                    device: &self.device,
                    shader_cache: &mut self.shader_cache,
                    camera_layout: &self.camera_layout,
                    shadow_layout: &self.shadow_layout,
                    tiled_shadow_layout: self.tiled_shadow_layout.as_ref(),
                    bindless_material_layout,
                    skin_layout: &self.skin_layout,
                    pipeline_cache: self.pipeline_cache.as_ref(),
                    capacity,
                },
                format,
                sample_count,
                program_shader::ShaderPermutation::PbrBasic,
                tiled,
                need_equal,
            );
        }
        if need_advanced {
            ready &= self.bindless_pipelines.ensure(
                pipelines::BindlessMaterialPipelineInputs {
                    device: &self.device,
                    shader_cache: &mut self.shader_cache,
                    camera_layout: &self.camera_layout,
                    shadow_layout: &self.shadow_layout,
                    tiled_shadow_layout: self.tiled_shadow_layout.as_ref(),
                    bindless_material_layout,
                    skin_layout: &self.skin_layout,
                    pipeline_cache: self.pipeline_cache.as_ref(),
                    capacity,
                },
                format,
                sample_count,
                program_shader::ShaderPermutation::PbrAdvanced,
                tiled,
                need_equal,
            );
        }
        ready
    }

    #[inline]
    pub(super) fn bindless_bundle_generation(&self) -> u64 {
        if self.bindless_textures.is_enabled() {
            self.bindless_textures
                .material_bind_group_generation()
                .wrapping_mul(2)
                .wrapping_add(1)
        } else {
            0
        }
    }

    /// Enable or disable the GPU pre-skinning compute pass when supported by the adapter.
    /// Gracefully stays disabled on WebGL2 / adapters lacking compute storage buffers.
    pub fn set_gpu_pre_skinning_enabled(&mut self, enabled: bool) {
        let prev = self.gpu_pre_skinning.is_enabled();
        self.gpu_pre_skinning.set_enabled(enabled);
        if self.gpu_pre_skinning.is_enabled() != prev {
            self.pre_skinned_slices.clear();
            self.shadow_cache.invalidate_all();
        }
    }

    /// Telemetry snapshot for the GPU pre-skinning compute pass.
    pub fn gpu_pre_skinning_stats(&self) -> crate::gpu_skinning::GpuPreSkinningStats {
        self.gpu_pre_skinning.stats()
    }

    /// Configure opt-in dynamic resolution scaling (`enabled: false` by default).
    pub fn set_dynamic_resolution(&mut self, config: crate::DynamicResolutionConfig) {
        self.dynamic_resolution.set_config(config);
        self.update_camera();
    }

    /// Current effective dynamic resolution scale (`1.0` when disabled).
    pub fn dynamic_resolution_scale(&self) -> f32 {
        self.dynamic_resolution.scale()
    }

    /// Snapshot of dynamic resolution controller state and adjustment counters.
    pub fn dynamic_resolution_stats(&self) -> crate::DynamicResolutionStats {
        self.dynamic_resolution.stats()
    }

    /// Feed a measured frame time in milliseconds to the dynamic resolution controller
    /// and return the updated active render scale factor.
    pub fn record_frame_time_ms(&mut self, ms: f32) -> f32 {
        let prev = self.dynamic_resolution.scale();
        let next = self.dynamic_resolution.record_frame_time_ms(ms);
        if (next - prev).abs() > f32::EPSILON {
            self.update_camera();
        }
        next
    }

    /// Enable or disable Tiled Forward+ compute light culling (up to 256 active local lights)
    /// when supported by the adapter. Gracefully stays disabled on WebGL2 / non-compute adapters.
    pub fn set_tiled_lighting_enabled(&mut self, enabled: bool) {
        if !self.tiled_lighting_caps.supported {
            return;
        }
        let was_enabled = self.tiled_lighting_enabled();
        if enabled {
            let pipeline_cache = self.pipeline_cache.as_ref();
            let culler = self.tiled_culler.get_or_insert_with(|| {
                crate::tiled_lighting::TiledLightCuller::new_with_cache(
                    &self.device,
                    &mut self.shader_cache,
                    pipeline_cache,
                )
            });
            culler.enabled = true;
            self.ensure_tiled_shadow_group();
        } else if let Some(culler) = self.tiled_culler.as_mut() {
            culler.enabled = false;
        }
        if was_enabled != self.tiled_lighting_enabled() {
            self.opaque_bundles.invalidate();
            self.frame_lights = None;
        }
    }

    /// Whether Tiled Forward+ compute light culling is currently enabled on this renderer.
    #[inline]
    pub fn tiled_lighting_enabled(&self) -> bool {
        self.tiled_lighting_caps.supported
            && self
                .tiled_culler
                .as_ref()
                .is_some_and(|culler| culler.enabled)
    }

    /// Snapshot of Tiled Forward+ capabilities, active tile grid, light count, and dispatches.
    pub fn tiled_lighting_stats(&self) -> crate::TiledLightingStats {
        match self.tiled_culler.as_ref() {
            Some(culler) => culler.stats(self.tiled_lighting_caps.supported),
            None => crate::TiledLightingStats::disabled(self.tiled_lighting_caps.supported),
        }
    }

    #[inline]
    fn tiled_shadow_group(&self) -> &wgpu::BindGroup {
        self.tiled_shadow_group
            .as_ref()
            .expect("tiled shadow bind group prepared before tiled draw")
    }

    #[inline]
    fn tiled_lighting_bundle_generation(&self) -> u64 {
        if self.tiled_lighting_enabled() {
            self.tiled_shadow_group_generation.max(1)
        } else {
            0
        }
    }

    fn ensure_tiled_shadow_layout(&mut self) -> &wgpu::BindGroupLayout {
        if self.tiled_shadow_layout.is_none() {
            self.tiled_shadow_layout = Some(self.device.create_bind_group_layout(
                &wgpu::BindGroupLayoutDescriptor {
                    label: Some("Tiled Forward+ shadow and light lists layout"),
                    entries: &[
                        wgpu::BindGroupLayoutEntry {
                            binding: 0,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Depth,
                                view_dimension: wgpu::TextureViewDimension::D2,
                                multisampled: false,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 1,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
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
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Uniform,
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 4,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Storage { read_only: true },
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 5,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Storage { read_only: true },
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                    ],
                },
            ));
        }
        self.tiled_shadow_layout.as_ref().unwrap()
    }

    fn ensure_tiled_shadow_group(&mut self) {
        let Some(buffer_gen) = self
            .tiled_culler
            .as_ref()
            .map(crate::tiled_lighting::TiledLightCuller::buffer_generation)
        else {
            return;
        };
        let sync_key = (self.shadow_group_generation, buffer_gen);
        if self.tiled_shadow_group.is_some() && self.tiled_shadow_group_sync == sync_key {
            return;
        }
        self.ensure_tiled_shadow_layout();
        let layout = self.tiled_shadow_layout.as_ref().unwrap();
        let culler = self.tiled_culler.as_ref().unwrap();
        self.tiled_shadow_group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Tiled Forward+ shadow and light lists group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.shadow_depth),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.shadow_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&self.local_shadow_depth),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: culler.fragment_params_buffer().as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: culler.lights_buffer().as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: culler.tile_light_lists_buffer().as_entire_binding(),
                },
            ],
        }));
        self.tiled_shadow_group_sync = sync_key;
        self.tiled_shadow_group_generation =
            self.tiled_shadow_group_generation.wrapping_add(1).max(1);
        self.opaque_bundles.invalidate();
    }

    fn tiled_mesh_pipelines(&self, sample_count: u32) -> &TiledMeshPipelines {
        if sample_count == 4 {
            match self.active_accumulation {
                post::Accumulation::Rgba16Float => self
                    .tiled_mesh_msaa_hdr
                    .as_ref()
                    .or(self.tiled_mesh_msaa_ldr.as_ref())
                    .expect("tiled MSAA mesh pipelines prepared before drawing"),
                _ => self
                    .tiled_mesh_msaa_ldr
                    .as_ref()
                    .expect("tiled MSAA mesh pipelines prepared before drawing"),
            }
        } else {
            match self.active_accumulation {
                post::Accumulation::Rgba16Float => self
                    .tiled_mesh_hdr
                    .as_ref()
                    .or(self.tiled_mesh_ldr.as_ref())
                    .expect("tiled HDR mesh pipelines prepared before drawing"),
                post::Accumulation::Rgba8UnormSrgb => self
                    .tiled_mesh_srgb
                    .as_ref()
                    .expect("tiled sRGB mesh pipelines prepared before drawing"),
                post::Accumulation::Rgba8Unorm => self
                    .tiled_mesh_ldr
                    .as_ref()
                    .expect("tiled LDR mesh pipelines prepared before drawing"),
            }
        }
    }

    fn ensure_tiled_mesh_pipelines(
        &mut self,
        accumulation: post::Accumulation,
        sample_count: u32,
        weighted: bool,
        batches: &[Batch],
    ) {
        self.ensure_tiled_shadow_layout();
        let tiled_shadow_layout = self.tiled_shadow_layout.clone().unwrap();
        let need_default_color = if sample_count == 4 {
            match accumulation {
                post::Accumulation::Rgba16Float => self.tiled_mesh_msaa_hdr.is_none(),
                _ => self.tiled_mesh_msaa_ldr.is_none(),
            }
        } else {
            match accumulation {
                post::Accumulation::Rgba16Float => self.tiled_mesh_hdr.is_none(),
                post::Accumulation::Rgba8UnormSrgb => self.tiled_mesh_srgb.is_none(),
                post::Accumulation::Rgba8Unorm => self.tiled_mesh_ldr.is_none(),
            }
        };
        let need_default_oit = weighted && self.tiled_oit_mesh.is_none();
        let mut compiled = 0u32;
        if need_default_color || need_default_oit {
            let default_program = program_shader::default_program();
            let mesh_wgsl = program_shader::mesh_tiled(&default_program);
            let shader = self.shader_cache.get_or_compile(
                &self.device,
                Some("Tiled Forward+ PBR scene"),
                &mesh_wgsl,
            );
            let layout = self
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Tiled Forward+ scene material layout"),
                    bind_group_layouts: &[
                        Some(&self.camera_layout),
                        Some(&tiled_shadow_layout),
                        Some(&self.material_layout),
                        Some(&self.skin_layout),
                    ],
                    immediate_size: 0,
                });
            if need_default_color {
                let format = accumulation.format();
                let built = TiledMeshPipelines {
                    opaque: pipelines::geometry_pipeline_mode_samples(
                        &self.device,
                        &shader,
                        &layout,
                        format,
                        GeometryPass::Opaque,
                        sample_count,
                        self.pipeline_cache.as_ref(),
                    ),
                    opaque_culled: pipelines::geometry_pipeline_mode_samples(
                        &self.device,
                        &shader,
                        &layout,
                        format,
                        GeometryPass::OpaqueCulled,
                        sample_count,
                        self.pipeline_cache.as_ref(),
                    ),
                    blend: pipelines::geometry_pipeline_mode_samples(
                        &self.device,
                        &shader,
                        &layout,
                        format,
                        GeometryPass::Blend,
                        sample_count,
                        self.pipeline_cache.as_ref(),
                    ),
                };
                if sample_count == 4 {
                    match accumulation {
                        post::Accumulation::Rgba16Float => self.tiled_mesh_msaa_hdr = Some(built),
                        _ => self.tiled_mesh_msaa_ldr = Some(built),
                    }
                } else {
                    match accumulation {
                        post::Accumulation::Rgba16Float => self.tiled_mesh_hdr = Some(built),
                        post::Accumulation::Rgba8UnormSrgb => self.tiled_mesh_srgb = Some(built),
                        post::Accumulation::Rgba8Unorm => self.tiled_mesh_ldr = Some(built),
                    }
                }
                compiled += 3;
            }
            if need_default_oit {
                self.tiled_oit_mesh = Some(oit::MeshPair {
                    accumulation: geometry_pipeline_mode(
                        &self.device,
                        &shader,
                        &layout,
                        wgpu::TextureFormat::Rgba16Float,
                        GeometryPass::Oit(oit::Phase::Accumulation),
                        self.pipeline_cache.as_ref(),
                    ),
                    revealage: geometry_pipeline_mode(
                        &self.device,
                        &shader,
                        &layout,
                        wgpu::TextureFormat::Rgba8Unorm,
                        GeometryPass::Oit(oit::Phase::Revealage),
                        self.pipeline_cache.as_ref(),
                    ),
                });
                compiled += 2;
            }
        }
        if batches.iter().any(|b| b.material.program.is_some()) {
            let device = &self.device;
            let shader_cache = &mut self.shader_cache;
            let params = program_gpu::TiledSurfaceEnsureParams {
                camera_layout: &self.camera_layout,
                tiled_shadow_layout: &tiled_shadow_layout,
                material_layout: &self.material_layout,
                skin_layout: &self.skin_layout,
                accumulation,
                sample_count,
                weighted,
                pipeline_cache: self.pipeline_cache.as_ref(),
            };
            let mut cache = self.programs.borrow_mut();
            cache.programs.retain(|_, program| {
                compiled += program.ensure_tiled(device, shader_cache, &params);
                true
            });
        }
        self.pipeline_prepares += compiled;
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "renderer_tests.rs"]
mod tests;

#[cfg(all(test, feature = "native"))]
#[path = "renderer_capabilities_tests.rs"]
mod capabilities_parity_tests;
